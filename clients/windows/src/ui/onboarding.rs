//! Interactive 720x700 First-Run Onboarding, WCAG-AA `OB` Canopy style,
//! pure-Rust layout/hit-testing, and offscreen PNG renderer (`--render-onboarding DIR`).
//!
//! 1:1 Rust port of macOS:
//! - `FreefallCore/Onboarding.swift`
//! - `FreefallApp/OnboardingStyle.swift`
//! - `FreefallApp/OnboardingView.swift`
//! - `FreefallApp/OnboardingAgentStep.swift`
//! - `FreefallApp/OnboardingVoiceStep.swift`
//! - `FreefallApp/OnboardingArt.swift`
//! - `FreefallApp/OnboardingRender.swift`
//!
//! Zero external Cargo crates: renders directly to RGBA buffers with analytical
//! SDF antialiasing and encodes standard RFC 1950/1951 PNG files.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};

use freefall_client_core::protocol::Mode;

// ============================================================================
// 1. Constants, OB WCAG-AA Palette & Sky Gradient Stops
// ============================================================================

/// Exact onboarding window dimensions (matches macOS `OnboardingView.size`).
pub const WINDOW_WIDTH: u32 = 720;
pub const WINDOW_HEIGHT: u32 = 700;
/// Exact practice stage height (matches macOS `OnboardingView.practiceHeight`).
pub const PRACTICE_HEIGHT: u32 = 168;

/// Instant dry-run command for "See it work first" and the practice screen.
pub const INSTANT_DEMO_TEXT: &str = "scroll down";

/// Windows Settings deep link for Microphone privacy.
pub const MICROPHONE_SETTINGS_URI: &str = "ms-settings:privacy-microphone";
/// Windows Settings deep link for Privacy & security overview.
pub const PRIVACY_SETTINGS_URI: &str = "ms-settings:privacy";
/// Windows Settings deep link for Display / Graphics capture troubleshooting.
pub const DISPLAY_SETTINGS_URI: &str = "ms-settings:display";

/// Explanation of Windows UIPI / elevated-window hook boundary shown on Permissions.
pub const ELEVATED_WINDOW_NOTE: &str = "Elevated (Administrator) windows block UI Automation and low-level hooks unless Freefall also runs as Administrator.";

/// Light or Dark theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ThemeMode {
    Light,
    Dark,
}

impl ThemeMode {
    pub const ALL: [Self; 2] = [Self::Light, Self::Dark];

    pub fn slug(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub fn from_name(name: &str) -> Self {
        if name.eq_ignore_ascii_case("dark") {
            Self::Dark
        } else {
            Self::Light
        }
    }
}

/// Exact hex color pair for Light and Dark modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ColorPair {
    pub light: u32,
    pub dark: u32,
}

impl ColorPair {
    pub const fn new(light: u32, dark: u32) -> Self {
        Self { light, dark }
    }

    pub const fn hex(self, mode: ThemeMode) -> u32 {
        match mode {
            ThemeMode::Light => self.light,
            ThemeMode::Dark => self.dark,
        }
    }

    pub const fn rgba(self, mode: ThemeMode) -> [u8; 4] {
        hex_rgba(self.hex(mode), 255)
    }
}

pub const fn hex_rgba(hex: u32, alpha: u8) -> [u8; 4] {
    [
        ((hex >> 16) & 0xFF) as u8,
        ((hex >> 8) & 0xFF) as u8,
        (hex & 0xFF) as u8,
        alpha,
    ]
}

/// Onboarding design tokens (`OnboardingStyle.OB` — WCAG 2.1 AA >= 4.5:1 in Light & Dark).
pub struct ObPalette;

impl ObPalette {
    pub const INK: ColorPair = ColorPair::new(0x15171C, 0xF3F4F7);
    pub const INK2: ColorPair = ColorPair::new(0x50555F, 0xB4B9C4);
    pub const SURFACE: ColorPair = ColorPair::new(0xFFFFFF, 0x17191F);
    pub const CARD: ColorPair = ColorPair::new(0xF6F7F9, 0x22252D);
    pub const CARD_ON: ColorPair = ColorPair::new(0xFFF3EE, 0x3A2620);
    pub const ACTION: ColorPair = ColorPair::new(0xC93C12, 0xC93C12);
    pub const ACTION_TEXT: ColorPair = ColorPair::new(0xFFFFFF, 0xFFFFFF);
    pub const ACCENT_TEXT: ColorPair = ColorPair::new(0xB33A10, 0xFF9A78);
    pub const OK: ColorPair = ColorPair::new(0x137A50, 0x4FD39A);
    pub const LINE: ColorPair = ColorPair::new(0xD5D8DE, 0x3A3E48);
    pub const HERO_INK: ColorPair = ColorPair::new(0x15171C, 0xFFFFFF);

    /// Sky band gradient stops (top -> bottom).
    pub const SKY_LIGHT: [u32; 4] = [0xA9C6F2, 0xD3DCEF, 0xF8D9C2, 0xF6BE9E];
    pub const SKY_DARK: [u32; 4] = [0x121A33, 0x1E2747, 0x3B2E4A, 0x5A3542];

    /// Buddy teardrop Canopy gradient tokens (for PracticeStage Drop).
    pub const CANOPY_HI: u32 = 0xFF8F61;
    pub const CANOPY: u32 = 0xFF6233;
    pub const CANOPY_DEEP: u32 = 0xE34A1C;

    /// Every text-on-background pair checked by WCAG 2.1 AA contrast tests.
    pub const TEXT_PAIRS: [(&'static str, ColorPair, ColorPair); 12] = [
        ("ink on surface", Self::INK, Self::SURFACE),
        ("ink2 on surface", Self::INK2, Self::SURFACE),
        ("ink on card", Self::INK, Self::CARD),
        ("ink2 on card", Self::INK2, Self::CARD),
        ("ink on selected card", Self::INK, Self::CARD_ON),
        ("ink2 on selected card", Self::INK2, Self::CARD_ON),
        ("accent on surface", Self::ACCENT_TEXT, Self::SURFACE),
        ("accent on card", Self::ACCENT_TEXT, Self::CARD),
        ("accent on selected card", Self::ACCENT_TEXT, Self::CARD_ON),
        ("ok on card", Self::OK, Self::CARD),
        ("ok on surface", Self::OK, Self::SURFACE),
        ("button text", Self::ACTION_TEXT, Self::ACTION),
    ];

    pub const fn sky(mode: ThemeMode) -> [u32; 4] {
        match mode {
            ThemeMode::Light => Self::SKY_LIGHT,
            ThemeMode::Dark => Self::SKY_DARK,
        }
    }

    /// Relative luminance per WCAG 2.1 (1:1 with `OB.luminance`).
    pub fn luminance(hex: u32) -> f64 {
        fn channel(v: u32) -> f64 {
            let c = f64::from(v) / 255.0;
            if c <= 0.03928 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        }
        0.2126 * channel((hex >> 16) & 0xFF) + 0.7152 * channel((hex >> 8) & 0xFF) + 0.0722 * channel(hex & 0xFF)
    }

    /// Contrast ratio per WCAG 2.1 (1:1 with `OB.contrast`).
    pub fn contrast(a: u32, b: u32) -> f64 {
        let la = Self::luminance(a);
        let lb = Self::luminance(b);
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    }
}

// ============================================================================
// 2. Pure OnboardingFlow State Machine (1:1 FreefallCore/Onboarding.swift)
// ============================================================================

/// The 5 onboarding pages across 3 header tabs plus optional Practice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum OnboardingStep {
    Agent = 0,
    Share = 1,
    Permissions = 2,
    Voice = 3,
    Practice = 4,
}

impl OnboardingStep {
    pub const ALL: [Self; 5] = [Self::Agent, Self::Share, Self::Permissions, Self::Voice, Self::Practice];

    pub fn name(self) -> &'static str {
        match self {
            Self::Agent => "Agent",
            Self::Share => "What is sent",
            Self::Permissions => "Permissions",
            Self::Voice => "Voice",
            Self::Practice => "Practice",
        }
    }

    pub fn tab(self) -> Option<OnboardingTab> {
        match self {
            Self::Agent | Self::Share => Some(OnboardingTab::Agent),
            Self::Permissions => Some(OnboardingTab::Permissions),
            Self::Voice => Some(OnboardingTab::Voice),
            Self::Practice => None,
        }
    }

    /// Stable persisted key (`onboardingStep` / `onboarding_resume_step`).
    pub fn key(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::Share => "share",
            Self::Permissions => "permissions",
            Self::Voice => "voice",
            Self::Practice => "practice",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.key() == key)
    }

    /// Maps `--shot onboarding-<name>` (including legacy seven-page names).
    pub fn from_shot_name(name: &str) -> Self {
        match name {
            "share" => Self::Share,
            "permissions" => Self::Permissions,
            "voice" => Self::Voice,
            "modes" | "try" | "practice" => Self::Practice,
            _ => Self::Agent,
        }
    }

    /// Skip never moves past a gate (`Share` or `Permissions`).
    pub fn is_gate(self) -> bool {
        matches!(self, Self::Share | Self::Permissions)
    }

    /// Sky band height per page (matches `OnboardingView.heroHeight`).
    pub fn hero_height(self) -> u32 {
        match self {
            Self::Agent | Self::Voice => 0,
            Self::Share => 160,
            Self::Permissions => 132,
            Self::Practice => PRACTICE_HEIGHT,
        }
    }

    fn next_linear(self) -> Option<Self> {
        match self {
            Self::Agent => Some(Self::Share),
            Self::Share => Some(Self::Permissions),
            Self::Permissions => Some(Self::Voice),
            Self::Voice => Some(Self::Practice),
            Self::Practice => None,
        }
    }

    fn prev_linear(self) -> Option<Self> {
        match self {
            Self::Agent => None,
            Self::Share => Some(Self::Agent),
            Self::Permissions => Some(Self::Share),
            Self::Voice => Some(Self::Permissions),
            Self::Practice => Some(Self::Voice),
        }
    }
}

/// The three tabs displayed at the top of every onboarding page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum OnboardingTab {
    Agent = 0,
    Permissions = 1,
    Voice = 2,
}

impl OnboardingTab {
    pub const ALL: [Self; 3] = [Self::Agent, Self::Permissions, Self::Voice];

    pub fn name(self) -> &'static str {
        match self {
            Self::Agent => "Agent",
            Self::Permissions => "Permissions",
            Self::Voice => "Voice",
        }
    }

    pub fn number(self) -> usize {
        self as usize + 1
    }
}

/// Live guard facts evaluated on every navigation move (`OnboardingFlow.Facts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct OnboardingFacts {
    /// Accepted consent covers every recipient that would receive data now.
    pub consent_covered: bool,
    /// UI Automation/Input, Screen Capture, and Microphone are all granted.
    pub permissions_granted: bool,
}

impl OnboardingFacts {
    pub const fn new(consent_covered: bool, permissions_granted: bool) -> Self {
        Self {
            consent_covered,
            permissions_granted,
        }
    }
}

/// Pure navigation & gate state machine (1:1 with `OnboardingFlow`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnboardingFlow {
    step: OnboardingStep,
    seen: BTreeSet<OnboardingStep>,
    finished: bool,
}

impl Default for OnboardingFlow {
    fn default() -> Self {
        Self::new(OnboardingStep::Agent)
    }
}

impl OnboardingFlow {
    pub const TAB_COUNT: usize = 3;
    pub const FIRST_LOOK_PROVIDER: &'static str = "Demo";

    pub fn new(step: OnboardingStep) -> Self {
        let mut seen = BTreeSet::new();
        seen.insert(step);
        Self {
            step,
            seen,
            finished: false,
        }
    }

    pub fn step(&self) -> OnboardingStep {
        self.step
    }

    pub fn seen(&self) -> &BTreeSet<OnboardingStep> {
        &self.seen
    }

    pub fn finished(&self) -> bool {
        self.finished
    }

    /// `"Step 2 of 3"`, or `"Practice, optional"`.
    pub fn position(&self) -> String {
        match self.step.tab() {
            Some(tab) => format!("Step {} of {}", tab.number(), Self::TAB_COUNT),
            None => "Practice, optional".into(),
        }
    }

    /// Screen-reader progress label (`OnboardingView.progressLabel`).
    pub fn progress_label(&self) -> String {
        match self.step.tab() {
            None => "All three steps done. Practice, optional.".into(),
            Some(tab) => format!(
                "Step {} of {}: {}{}",
                tab.number(),
                Self::TAB_COUNT,
                tab.name(),
                if self.step == OnboardingStep::Share {
                    ", what is sent"
                } else {
                    ""
                }
            ),
        }
    }

    pub fn can_go_back(&self) -> bool {
        self.step != OnboardingStep::Agent && !self.finished
    }

    /// Skip is offered on `Agent` (lands on `Share`) and `Voice` (lands on `Practice`).
    /// Never offered on a gate (`Share`, `Permissions`) or `Practice`.
    pub fn can_skip(&self) -> bool {
        matches!(self.step, OnboardingStep::Agent | OnboardingStep::Voice) && !self.finished
    }

    pub fn can_continue(&self, f: OnboardingFacts) -> bool {
        if self.finished {
            return false;
        }
        match self.step {
            OnboardingStep::Share => f.consent_covered,
            OnboardingStep::Practice => self.can_finish(f),
            _ => true,
        }
    }

    /// "See it work first" on the Agent page: allowed ONLY when the app can start
    /// its own local Demo brain and no session is currently open.
    pub fn first_look_allowed(auto_start_brain: bool, brain_url: &str, session_open: bool) -> bool {
        auto_start_brain && local_endpoint(brain_url).is_some() && !session_open
    }

    /// True only after `Share` has been shown, flow is past `Share`, and consent covers all recipients.
    pub fn may_send(&self, f: OnboardingFacts) -> bool {
        f.consent_covered && self.seen.contains(&OnboardingStep::Share) && self.step > OnboardingStep::Share
    }

    /// Finishing requires covered consent plus both `Share` and `Permissions` seen (or passed over).
    pub fn can_finish(&self, f: OnboardingFacts) -> bool {
        f.consent_covered
            && self.seen.contains(&OnboardingStep::Share)
            && self.seen.contains(&OnboardingStep::Permissions)
    }

    pub fn can_enter(&self, target: OnboardingStep, f: OnboardingFacts) -> bool {
        target <= OnboardingStep::Share || (f.consent_covered && self.seen.contains(&OnboardingStep::Share))
    }

    fn go(&mut self, s: OnboardingStep) {
        self.step = s;
        self.seen.insert(s);
    }

    /// Continue forward. Leaving `Share` with all permissions granted skips `Permissions`
    /// straight to `Voice` (counting `Permissions` as seen).
    pub fn next(&mut self, f: OnboardingFacts) -> bool {
        if !self.can_continue(f) {
            return false;
        }
        let Some(mut n) = self.step.next_linear() else {
            self.finished = true;
            return true;
        };
        if !self.can_enter(n, f) {
            return false;
        }
        if n == OnboardingStep::Permissions && f.permissions_granted {
            self.seen.insert(OnboardingStep::Permissions);
            n = OnboardingStep::Voice;
        }
        self.go(n);
        true
    }

    pub fn back(&mut self) -> bool {
        if !self.can_go_back() {
            return false;
        }
        let Some(p) = self.step.prev_linear() else {
            return false;
        };
        self.go(p);
        true
    }

    /// Where Skip lands: next gate after current step, else `Practice`. Never passes a gate.
    pub fn skip_target(&self, _f: OnboardingFacts) -> Option<OnboardingStep> {
        if !self.can_skip() {
            return None;
        }
        OnboardingStep::ALL
            .into_iter()
            .find(|s| *s > self.step && s.is_gate())
            .or(Some(OnboardingStep::Practice))
    }

    pub fn skip(&mut self, f: OnboardingFacts) -> bool {
        let Some(target) = self.skip_target(f) else {
            return false;
        };
        if !self.can_enter(target, f) {
            return false;
        }
        self.go(target);
        true
    }

    /// A flow walked through every prior step with consent covered (for previews/shots).
    pub fn walked(to: OnboardingStep) -> Self {
        let mut f = Self::new(OnboardingStep::Agent);
        let facts = OnboardingFacts::new(true, false);
        while f.step < to && f.next(facts) {}
        f
    }

    /// Resumes from `saved` (`OnboardingStep::key`) walking the same gates as a user.
    pub fn resume(saved: Option<&str>, f: OnboardingFacts) -> Self {
        let mut flow = Self::new(OnboardingStep::Agent);
        let Some(target) = saved.and_then(OnboardingStep::from_key) else {
            return flow;
        };
        while flow.step < target && flow.next(f) {}
        flow
    }
}

/// Permissions row folding state (`PermissionFocus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionFocus {
    Done,
    Current,
    Waiting,
}

impl PermissionFocus {
    /// Granted rows fold to `Done`; the first missing row is `Current`; remaining missing rows are `Waiting`.
    pub fn rows(granted: &[bool]) -> Vec<Self> {
        let first_missing = granted.iter().position(|g| !g);
        granted
            .iter()
            .enumerate()
            .map(|(i, &ok)| {
                if ok {
                    Self::Done
                } else if Some(i) == first_missing {
                    Self::Current
                } else {
                    Self::Waiting
                }
            })
            .collect()
    }
}

/// Parses a loopback `ws://` or `wss://` endpoint (`BrainLaunch.localEndpoint`).
pub fn local_endpoint(url: &str) -> Option<(String, u16)> {
    let trimmed = url.trim();
    let rest = trimmed
        .strip_prefix("ws://")
        .or_else(|| trimmed.strip_prefix("wss://"))?;
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    let (host, port_str) = if let Some(v6) = authority.strip_prefix('[') {
        let (h, after) = v6.split_once(']')?;
        let p = after.strip_prefix(':');
        if !after.is_empty() && p.is_none() {
            return None;
        }
        (h, p)
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        (h, Some(p))
    } else {
        (authority, None)
    };
    let port = match port_str {
        Some(s) => {
            let p = s.parse::<u16>().ok()?;
            if p == 0 {
                return None;
            }
            p
        }
        None => 8765,
    };
    let lower = host.to_ascii_lowercase();
    match lower.as_str() {
        "127.0.0.1" | "localhost" => Some(("127.0.0.1".into(), port)),
        "::1" => Some(("::1".into(), port)),
        _ => None,
    }
}

// ============================================================================
// 3. Providers, Disclosure Consent, KeyCheck & Agent CLIs
// ============================================================================

pub const CHATGPT_PROVIDER_NAME: &str = "ChatGPT plan";

/// Provider catalog entry (`BrainLaunch.Provider`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProviderInfo {
    pub name: &'static str,
    pub vendor: &'static str,
    pub key_account: Option<&'static str>,
    pub default_model: &'static str,
    pub key_hint: &'static str,
}

impl ProviderInfo {
    pub const fn scripted(self) -> bool {
        matches!(self.vendor.as_bytes(), b"fake")
    }
}

/// All 8 Freefall providers (1:1 `BrainLaunch.providers`).
pub const PROVIDERS: [ProviderInfo; 8] = [
    ProviderInfo {
        name: "OpenRouter",
        vendor: "openrouter",
        key_account: Some("OPENROUTER_API_KEY"),
        default_model: "anthropic/claude-haiku-5.5",
        key_hint: "One key for many models: openrouter.ai/keys",
    },
    ProviderInfo {
        name: "OpenAI",
        vendor: "openai",
        key_account: Some("OPENAI_API_KEY"),
        default_model: "gpt-6-luna",
        key_hint: "platform.openai.com/api-keys",
    },
    ProviderInfo {
        name: "Anthropic",
        vendor: "anthropic",
        key_account: Some("ANTHROPIC_API_KEY"),
        default_model: "claude-haiku-5-5",
        key_hint: "console.anthropic.com/settings/keys",
    },
    ProviderInfo {
        name: "Gemini",
        vendor: "gemini",
        key_account: Some("GEMINI_API_KEY"),
        default_model: "gemini-3.1-flash-lite",
        key_hint: "aistudio.google.com/apikey",
    },
    ProviderInfo {
        name: "DeepSeek",
        vendor: "deepseek",
        key_account: Some("DEEPSEEK_API_KEY"),
        default_model: "deepseek-flash",
        key_hint: "platform.deepseek.com/api_keys",
    },
    ProviderInfo {
        name: "Local",
        vendor: "ollama",
        key_account: None,
        default_model: "qwen3-vl:4b-instruct",
        key_hint: "Runs on this PC with Ollama, no key needed",
    },
    ProviderInfo {
        name: CHATGPT_PROVIDER_NAME,
        vendor: "chatgpt",
        key_account: None,
        default_model: "default",
        key_hint: "Uses your own Codex CLI (codex login), no API key",
    },
    ProviderInfo {
        name: "Demo",
        vendor: "fake",
        key_account: None,
        default_model: "demo",
        key_hint: "A scripted model for a first look: no key, no network",
    },
];

/// Providers offered in "Configure manually" (matches `OnboardingView.manualProviders`, including DeepSeek).
pub const MANUAL_PROVIDERS: [(&str, &str); 6] = [
    ("OpenAI", "OpenAI"),
    ("Anthropic", "Anthropic"),
    ("Gemini", "Gemini"),
    ("OpenRouter", "OpenRouter"),
    ("DeepSeek", "DeepSeek"),
    ("Local", "Ollama"),
];

pub fn provider_by_name(name: &str) -> ProviderInfo {
    PROVIDERS
        .into_iter()
        .find(|p| p.name.eq_ignore_ascii_case(name))
        .unwrap_or(PROVIDERS[0])
}

pub fn provider_spec(provider: &str, model: &str) -> String {
    let p = provider_by_name(provider);
    let m = model.trim();
    format!("{}:{}", p.vendor, if m.is_empty() { p.default_model } else { m })
}

pub fn local_pull_hint(model: &str) -> String {
    let local = provider_by_name("Local");
    let m = model.trim();
    let name = if m.is_empty() { local.default_model } else { m };
    let size = if name == local.default_model {
        " (a 3.3 GB download)"
    } else {
        ""
    };
    format!(
        "Ollama on this PC. No key, no cloud. Install Ollama, then run ollama pull {name} once in Terminal{size}. Freefall never downloads it for you."
    )
}

pub fn effective_mode(requested: Mode, provider: &str, drive_consent: bool) -> Mode {
    if provider_by_name(provider).scripted() {
        return if requested == Mode::Guide {
            Mode::Guide
        } else {
            Mode::DryRun
        };
    }
    if requested == Mode::Drive && !drive_consent {
        return Mode::Background;
    }
    requested
}

/// What a settings change does to a running setup (`BrainLaunch.SettingsChange`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsChange {
    Nothing,
    Reconnect,
    Restart,
}

pub fn settings_change(brain_running: bool, session_open: bool) -> SettingsChange {
    if brain_running {
        SettingsChange::Restart
    } else if session_open {
        SettingsChange::Reconnect
    } else {
        SettingsChange::Nothing
    }
}

/// Agent CLI accounts detected on this PC (`AgentCLI`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AgentCli {
    Codex,
    Claude,
    Antigravity,
}

impl AgentCli {
    pub const ALL: [Self; 3] = [Self::Codex, Self::Claude, Self::Antigravity];

    pub fn account_name(self) -> &'static str {
        match self {
            Self::Codex => "ChatGPT",
            Self::Claude => "Claude",
            Self::Antigravity => "Antigravity",
        }
    }

    pub fn button_title(self) -> &'static str {
        match self {
            Self::Codex => "Use ChatGPT",
            Self::Claude => "Add Anthropic key",
            Self::Antigravity => "Add Gemini key",
        }
    }

    pub fn card_line(self) -> &'static str {
        match self {
            Self::Codex => "Your ChatGPT plan through the Codex CLI. No API key.",
            Self::Claude => "Anthropic lets only its own apps use a Claude plan. Add an Anthropic API key instead.",
            Self::Antigravity => "Freefall cannot use Antigravity yet. A Gemini API key works today.",
        }
    }

    pub fn route(self) -> AgentRoute {
        match self {
            Self::Codex => AgentRoute::Provider(CHATGPT_PROVIDER_NAME),
            Self::Claude => AgentRoute::Manual("Anthropic"),
            Self::Antigravity => AgentRoute::Manual("Gemini"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentRoute {
    Provider(&'static str),
    Manual(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentAccountStatus {
    Checking,
    Missing,
    SignedIn,
    ApiKeyOnly,
    SignedOut,
    Unknown,
    TimedOut,
}

impl AgentAccountStatus {
    pub fn is_signed_in(self) -> bool {
        self == Self::SignedIn
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatGptSignIn {
    Unchecked,
    Missing,
    SignedOut,
    ApiKey,
    ChatGpt,
    Unknown,
}

impl ChatGptSignIn {
    pub fn usable(self) -> bool {
        self == Self::ChatGpt
    }

    pub fn can_sign_in(self) -> bool {
        matches!(self, Self::SignedOut | Self::ApiKey | Self::Unknown)
    }

    pub fn summary(self) -> &'static str {
        match self {
            Self::Unchecked => "Not checked yet.",
            Self::Missing => "Codex CLI is not installed on this PC.",
            Self::SignedOut => "Codex CLI is installed, but not signed in.",
            Self::ApiKey => "Codex CLI is using an API key, not a ChatGPT sign-in.",
            Self::ChatGpt => "Signed in to ChatGPT in the Codex CLI.",
            Self::Unknown => "Could not check Codex CLI sign-in status.",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ChatGptSignInFlow {
    #[default]
    Idle,
    Waiting {
        page: Option<String>,
    },
    Failed(String),
}

/// API key verification verdict (`KeyCheck.Verdict`), adapted to Windows Credential Manager.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyCheckVerdict {
    Valid,
    Limited,
    Refused,
    Unreachable,
    NotVerified,
}

impl KeyCheckVerdict {
    pub fn saves(self) -> bool {
        matches!(self, Self::Valid | Self::Limited | Self::NotVerified)
    }

    pub fn message(self) -> &'static str {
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum KeyCheckPhase {
    #[default]
    Idle,
    Checking,
    Done(KeyCheckVerdict),
}

/// Unsaved API key draft (never written to disk or logged).
/// Custom `Debug` redacts `value` so pasted API keys can never leak.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct KeyDraft {
    pub value: String,
    pub replacing: bool,
    pub save_failed: bool,
}

impl fmt::Debug for KeyDraft {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeyDraft")
            .field("has_value", &self.can_save())
            .field("masked_len", &self.masked_len())
            .field("replacing", &self.replacing)
            .field("save_failed", &self.save_failed)
            .finish()
    }
}

impl KeyDraft {
    pub fn can_save(&self) -> bool {
        !self.value.trim().is_empty()
    }

    pub fn masked_len(&self) -> usize {
        self.value.trim().chars().count().min(20)
    }

    pub fn begin_replacement(&mut self) {
        self.value.clear();
        self.replacing = true;
        self.save_failed = false;
    }

    pub fn clear_saved(&mut self) {
        self.value.clear();
        self.replacing = false;
        self.save_failed = false;
    }
}

/// Planned HTTP GET check request (`KeyCheck.plan`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyCheckRequest {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub timeout_secs: u64,
    pub custom: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyCheckPlan {
    Send(KeyCheckRequest),
    SaveUnchecked,
    None,
}

pub fn is_loopback_host(host: &str) -> bool {
    let h = host.trim().trim_matches(|c| c == '[' || c == ']').to_ascii_lowercase();
    if h == "localhost" || h == "::1" || h == "0:0:0:0:0:0:0:1" {
        return true;
    }
    let parts: Vec<&str> = h.split('.').collect();
    parts.len() == 4 && parts[0] == "127" && parts.iter().all(|p| p.parse::<u8>().is_ok())
}

/// Matches `KeyCheck.brainAllows` (HTTPS anywhere; cleartext HTTP only for loopback or explicit override; no credentials).
pub fn brain_allows_base_url(base_url: &str, allow_cleartext: bool) -> bool {
    let trimmed = base_url.trim();
    let Some((scheme, rest)) = trimmed.split_once("://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    let host = if let Some(v6) = authority.strip_prefix('[') {
        v6.split(']').next().unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    };
    if host.is_empty() {
        return false;
    }
    match scheme.to_ascii_lowercase().as_str() {
        "https" => true,
        "http" => allow_cleartext || is_loopback_host(host.trim_end_matches('.')),
        _ => false,
    }
}

pub fn key_check_plan(provider: &str, key: &str, base_url: Option<&str>, allow_cleartext: bool) -> KeyCheckPlan {
    let k = key.trim();
    if k.is_empty() {
        return KeyCheckPlan::None;
    }
    let (default_base, path, headers): (&str, &str, Vec<(String, String)>) = match provider {
        "OpenAI" => (
            "https://api.openai.com/v1",
            "/models",
            vec![("Authorization".into(), format!("Bearer {k}"))],
        ),
        "Anthropic" => (
            "https://api.anthropic.com/v1",
            "/models",
            vec![
                ("x-api-key".into(), k.into()),
                ("anthropic-version".into(), "2023-06-01".into()),
            ],
        ),
        "Gemini" => (
            "https://generativelanguage.googleapis.com/v1beta",
            "/models",
            vec![("x-goog-api-key".into(), k.into())],
        ),
        "OpenRouter" => (
            "https://openrouter.ai/api/v1",
            "/key",
            vec![("Authorization".into(), format!("Bearer {k}"))],
        ),
        "DeepSeek" => (
            "https://api.deepseek.com",
            "/models",
            vec![("Authorization".into(), format!("Bearer {k}"))],
        ),
        _ => return KeyCheckPlan::None,
    };
    let custom = base_url.unwrap_or("").trim().trim_end_matches('/');
    let is_custom = !custom.is_empty() && custom != default_base;
    if is_custom && !brain_allows_base_url(custom, allow_cleartext) {
        return KeyCheckPlan::SaveUnchecked;
    }
    let base = if is_custom { custom } else { default_base };
    KeyCheckPlan::Send(KeyCheckRequest {
        url: format!("{base}{path}"),
        headers,
        timeout_secs: 10,
        custom: is_custom,
    })
}

pub fn key_check_verdict(status: Option<u16>, custom: bool) -> KeyCheckVerdict {
    let Some(code) = status else {
        return if custom {
            KeyCheckVerdict::NotVerified
        } else {
            KeyCheckVerdict::Unreachable
        };
    };
    match code {
        200..=299 => KeyCheckVerdict::Valid,
        401 | 403 => KeyCheckVerdict::Refused,
        402 | 429 => KeyCheckVerdict::Limited,
        400 if !custom => KeyCheckVerdict::Refused,
        _ if custom => KeyCheckVerdict::NotVerified,
        _ => KeyCheckVerdict::Unreachable,
    }
}

/// Whole screen vs Private mode (one app).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CaptureScopeChoice {
    #[default]
    WholeScreen,
    PrivateApp,
}

/// Consent record (`Disclosure.Consent`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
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
        recipients
            .iter()
            .filter(|r| !self.accepted.as_ref().is_some_and(|set| set.contains(r.as_str())))
            .cloned()
            .collect()
    }

    /// True once accepted at least once AND covering every current recipient.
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
}

pub fn company_for_vendor(vendor: &str) -> Option<&'static str> {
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

fn model_company(model: &str) -> Option<&'static str> {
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

fn remote_ollama(base_url: Option<&str>) -> Option<String> {
    let raw = base_url?.trim();
    if raw.is_empty() {
        return None;
    }
    let rest = raw.split_once("://").map_or(raw, |(_, r)| r);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let authority = authority.rsplit_once('@').map_or(authority, |(_, a)| a);
    let host = if let Some(v6) = authority.strip_prefix('[') {
        v6.split(']').next().unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    };
    if host.is_empty() {
        return Some(format!("the Ollama server at {raw}"));
    }
    if is_loopback_host(host) {
        None
    } else {
        Some(format!("the Ollama server at {host}"))
    }
}

pub fn disclosure_recipients(
    provider: &str,
    model: Option<&str>,
    live_provider: Option<&str>,
    openai_key: bool,
    local_base_url: Option<&str>,
    voice_local: bool,
) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut add = |item: Option<String>| {
        if let Some(name) = item
            && !out.contains(&name)
        {
            out.push(name);
        }
    };
    let p = provider_by_name(provider);
    let planner = company_for_vendor(p.vendor).map(|co| match model.and_then(model_company) {
        Some(routed) if routed != co => format!("{co} ({routed} model)"),
        _ => co.to_string(),
    });
    add(planner);
    if p.vendor == "ollama" {
        add(remote_ollama(local_base_url));
    }
    if !voice_local
        && let Some(live) = live_provider
        && let Some(vendor) = live.split(':').next()
    {
        add(company_for_vendor(vendor).map(str::to_string));
    }
    if openai_key {
        add(Some("OpenAI".into()));
    }
    out
}

pub fn disclosure_list(names: &[String]) -> String {
    match names.len() {
        0 => String::new(),
        1 => names[0].clone(),
        n => format!("{} and {}", names[..n - 1].join(", "), names[n - 1]),
    }
}

pub const ON_DEVICE_SPEECH_NOTE: &str = "If your speech setting cannot turn a push to talk into text, Windows on-device speech recognition does it on this PC. Nothing is sent for that.";
pub const PRIVATE_MODE_HINT: &str = "Private mode sends only the windows of one app you pick.";
pub const DEMO_LINE: &str =
    "Demo runs on this PC and never acts. It shows a plan and where it would act. Pick a real model to get work done.";
pub const FIRST_LOOK_HINT: &str = "A dry run with no model, no key and no permission: Freefall turns the words into a scroll and shows it. Nothing moves, nothing is captured and nothing leaves this PC.";

pub fn first_run_disclosure(recipients: &[String], voice_local: bool, memory_on: bool) -> String {
    if recipients.is_empty() {
        let base = "Freefall reads your screen, your voice and the text of the app you are using on this PC only, while it is running.";
        return if memory_on {
            format!("{base} Memory is on: your recent tasks and stated preferences stay on this PC in ~/.freefall.")
        } else {
            base.into()
        };
    }
    let who = disclosure_list(recipients);
    let base = if voice_local {
        format!(
            "Freefall sends your screen and the text of the app you are using to {who}, while it is running. Your voice stays on this PC."
        )
    } else {
        format!(
            "Freefall sends your screen, your voice and the text of the app you are using to {who}, while it is running."
        )
    };
    if memory_on {
        format!(
            "{base} Memory is on: your requests also carry a short list of your recent tasks and stated preferences, kept only on this PC in ~/.freefall."
        )
    } else {
        base
    }
}

pub fn new_recipients_line(new: &[String]) -> Option<String> {
    if new.is_empty() {
        None
    } else {
        Some(format!("New since you last agreed: {}.", disclosure_list(new)))
    }
}

pub fn disclosure_indicator(
    scope: CaptureScopeChoice,
    target_app: Option<&str>,
    recipients: &[String],
    voice_local: bool,
) -> String {
    let stays = if voice_local {
        "; your voice stays on this PC"
    } else {
        ""
    };
    match scope {
        CaptureScopeChoice::WholeScreen => {
            if recipients.is_empty() {
                "Your screen, voice and app text stay on this PC".into()
            } else if voice_local {
                format!(
                    "Shared with {} when you ask: your screen and app text{stays}",
                    disclosure_list(recipients)
                )
            } else {
                format!(
                    "Shared with {} when you ask: your screen, voice and app text",
                    disclosure_list(recipients)
                )
            }
        }
        CaptureScopeChoice::PrivateApp => match target_app.filter(|a| !a.trim().is_empty()) {
            None => "Private mode: pick an app to share first".into(),
            Some(app) if recipients.is_empty() => format!("Private: only {app}, and it stays on this PC"),
            Some(app) => format!(
                "Private: {app} only, shared with {} when you ask{stays}",
                disclosure_list(recipients)
            ),
        },
    }
}

// ============================================================================
// 4. Windows Permissions & Readiness
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MicPermissionStatus {
    Allowed,
    NotAsked,
    Denied,
    Restricted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowsPermissions {
    pub ui_automation_input: bool,
    pub screen_capture: bool,
    pub microphone: MicPermissionStatus,
}

impl Default for WindowsPermissions {
    fn default() -> Self {
        Self {
            ui_automation_input: true,
            screen_capture: true,
            microphone: MicPermissionStatus::NotAsked,
        }
    }
}

impl WindowsPermissions {
    pub fn grants(self) -> [bool; 3] {
        [
            self.ui_automation_input,
            self.screen_capture,
            self.microphone == MicPermissionStatus::Allowed,
        ]
    }

    pub fn granted_count(self) -> usize {
        self.grants().into_iter().filter(|&g| g).count()
    }

    pub fn all_granted(self) -> bool {
        self.granted_count() == 3
    }

    pub fn mic_note(self) -> Option<&'static str> {
        match self.microphone {
            MicPermissionStatus::Denied => {
                Some("Turn on desktop app access in Settings > Privacy & security > Microphone.")
            }
            MicPermissionStatus::Restricted => Some("Windows policy restricts microphone access on this PC."),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PermissionRowInfo {
    pub name: &'static str,
    pub short_tile: &'static str,
    pub why: &'static str,
    pub settings_uri: &'static str,
    pub extra_note: Option<&'static str>,
}

pub const WINDOWS_PERMISSIONS: [PermissionRowInfo; 3] = [
    PermissionRowInfo {
        name: "UI Automation & Input",
        short_tile: "Act",
        why: "Press buttons and type for you. Stops the moment you touch the mouse.",
        settings_uri: PRIVACY_SETTINGS_URI,
        extra_note: Some(ELEVATED_WINDOW_NOTE),
    },
    PermissionRowInfo {
        name: "Screen Capture",
        short_tile: "See",
        why: "See your screen via Windows Graphics Capture, so it knows where to click.",
        settings_uri: DISPLAY_SETTINGS_URI,
        extra_note: None,
    },
    PermissionRowInfo {
        name: "Microphone",
        short_tile: "Hear",
        why: "Hear you while you hold the talk keys.",
        settings_uri: MICROPHONE_SETTINGS_URI,
        extra_note: None,
    },
];

/// Validates that a deep-link URI is a strictly safe `ms-settings:` URI with no shell metacharacters.
pub fn is_allowed_settings_uri(uri: &str) -> bool {
    let Some(rest) = uri.strip_prefix("ms-settings:") else {
        return false;
    };
    !rest.is_empty()
        && rest
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

/// Launches a validated `ms-settings:` Windows Settings page (fail-closed on invalid URIs).
pub fn open_windows_settings(uri: &str) -> Result<(), String> {
    if !is_allowed_settings_uri(uri) {
        return Err(format!("refused settings URI: {uri}"));
    }
    #[cfg(windows)]
    {
        // Safe explorer.exe launch avoids cmd.exe metacharacter interpretation.
        std::process::Command::new("explorer.exe")
            .arg(uri)
            .spawn()
            .map_err(|e| format!("could not open Windows Settings ({uri}): {e}"))?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        Err(format!("Windows Settings URI {uri} can only be opened on Windows"))
    }
}

// ============================================================================
// 5. Voice, Shortcuts, Hold-to-Talk Test Meter & On-Device Speech Installer
// ============================================================================

/// Keyboard shortcut representation for Push-to-Talk & Open Command Box.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutBinding {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub win: bool,
    pub key: String,
}

impl ShortcutBinding {
    pub fn default_talk() -> Self {
        Self {
            ctrl: true,
            shift: false,
            alt: false,
            win: false,
            key: "Space".into(),
        }
    }

    pub fn migrated_talk() -> Self {
        Self {
            ctrl: true,
            shift: true,
            alt: false,
            win: false,
            key: "Space".into(),
        }
    }

    pub fn default_open() -> Self {
        Self {
            ctrl: true,
            shift: false,
            alt: true,
            win: false,
            key: "Space".into(),
        }
    }

    pub fn keycaps(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.ctrl {
            out.push("Ctrl".into());
        }
        if self.shift {
            out.push("Shift".into());
        }
        if self.alt {
            out.push("Alt".into());
        }
        if self.win {
            out.push("Win".into());
        }
        out.push(self.key.clone());
        out
    }

    pub fn display(&self) -> String {
        self.keycaps().join("+")
    }

    pub fn words(&self) -> String {
        self.keycaps().join(" ")
    }

    pub fn is_function_key(&self) -> bool {
        self.key
            .strip_prefix('F')
            .or_else(|| self.key.strip_prefix('f'))
            .and_then(|n| n.parse::<u8>().ok())
            .is_some_and(|n| (1..=24).contains(&n))
    }

    /// Validates against Windows `ShortcutRules` (§6.3).
    pub fn validate(&self, others: &[&ShortcutBinding]) -> Result<(), String> {
        let k = self.key.trim();
        if k.is_empty() {
            return Err("Pick a key for the shortcut.".into());
        }
        if k.eq_ignore_ascii_case("Esc") || k.eq_ignore_ascii_case("Escape") {
            return Err("Esc is reserved for stopping Freefall.".into());
        }
        let has_primary_mod = self.ctrl || self.alt || self.win;
        if !has_primary_mod && !self.is_function_key() {
            return Err("Include Ctrl, Alt or Win (or pick a function key F1-F24).".into());
        }
        let up = k.to_ascii_uppercase();
        let reserved = (self.alt && !self.ctrl && !self.win && matches!(up.as_str(), "TAB" | "F4"))
            || (self.ctrl && self.alt && matches!(up.as_str(), "DEL" | "DELETE"))
            || (self.win && !self.ctrl && !self.alt && matches!(up.as_str(), "L" | "SPACE" | "TAB"))
            || (self.ctrl && self.shift && !self.alt && !self.win && matches!(up.as_str(), "ESC" | "ESCAPE"))
            || (self.ctrl
                && !self.shift
                && !self.alt
                && !self.win
                && matches!(up.as_str(), "C" | "V" | "X" | "Z" | "A" | "Q" | "W"));
        if reserved {
            return Err(format!("{} is reserved by Windows.", self.display()));
        }
        if others.contains(&self) {
            return Err(format!(
                "{} is already used by another Freefall shortcut.",
                self.display()
            ));
        }
        Ok(())
    }
}

/// Interactive shortcut recorder state for onboarding Voice & Shortcuts.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ShortcutRecorder {
    pub recording: bool,
    pub error: Option<String>,
}

impl ShortcutRecorder {
    pub fn begin(&mut self) {
        self.recording = true;
        self.error = None;
    }

    pub fn cancel(&mut self) {
        self.recording = false;
        self.error = None;
    }

    pub fn record(&mut self, candidate: ShortcutBinding, others: &[&ShortcutBinding]) -> Option<ShortcutBinding> {
        if !self.recording {
            return None;
        }
        match candidate.validate(others) {
            Ok(()) => {
                self.recording = false;
                self.error = None;
                Some(candidate)
            }
            Err(msg) => {
                self.error = Some(msg);
                None
            }
        }
    }
}

/// Exact RMS dBFS meter formula (§5.1): -50..0 dBFS mapped to 0.0..=1.0.
pub fn pcm16_rms_dbfs(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return -90.0;
    }
    let sum_sq: f64 = samples
        .iter()
        .map(|&s| {
            let v = f64::from(s) / 32768.0;
            v * v
        })
        .sum();
    let rms = (sum_sq / samples.len() as f64).sqrt().max(1e-9);
    (20.0 * rms.log10()) as f32
}

pub fn dbfs_to_meter_level(dbfs: f32) -> f32 {
    ((dbfs + 50.0) / 50.0).clamp(0.0, 1.0)
}

/// On-device speech model catalog (1:1 `LocalSpeechModel.all`, §5.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalSpeechModel {
    pub id: &'static str,
    pub name: &'static str,
    pub size: &'static str,
    pub note: &'static str,
}

impl LocalSpeechModel {
    pub const DEFAULT_ID: &'static str = "parakeet:v3";

    pub const ALL: [Self; 4] = [
        Self {
            id: "parakeet:v3",
            name: "Parakeet v3",
            size: "670 MB",
            note: "Recommended. Accurate and quick, 25 European languages.",
        },
        Self {
            id: "canary:180m-flash",
            name: "Canary 180M Flash",
            size: "580 MB",
            note: "Fastest, but misses more words. English, French, German or Spanish.",
        },
        Self {
            id: "whisper:small",
            name: "Whisper Small",
            size: "250 MB",
            note: "Smallest, 99 languages. Quick on CPU; lighter on single words.",
        },
        Self {
            id: "whisper:turbo",
            name: "Whisper Turbo",
            size: "1.1 GB",
            note: "Accurate, 99 languages. Uses up to 4 GB of memory.",
        },
    ];

    pub fn is_default(self) -> bool {
        self.id == Self::DEFAULT_ID
    }

    pub fn named(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.id == id)
    }
}

/// 12 spoken languages (`BrainLaunch.Voice.languages`).
pub const SPOKEN_LANGUAGES: [(&str, &str); 12] = [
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

#[derive(Debug, Clone, PartialEq)]
pub enum SpeechModelState {
    Checking,
    Unavailable,
    Missing,
    Ready,
    Downloading(f64),
    Failed(String),
}

impl SpeechModelState {
    pub fn parse_line(line: &str) -> Option<Self> {
        let mut parts = line.trim().splitn(2, ' ');
        let head = parts.next()?;
        let tail = parts.next().map(str::trim);
        match head {
            "unavailable" => Some(Self::Unavailable),
            "missing" => Some(Self::Missing),
            "ready" => Some(Self::Ready),
            "progress" => {
                let p = tail?.parse::<f64>().ok()?;
                Some(Self::Downloading(p.clamp(0.0, 1.0)))
            }
            "error" => Some(Self::Failed(
                tail.filter(|s| !s.is_empty())
                    .unwrap_or("The speech model could not be installed.")
                    .to_string(),
            )),
            _ => None,
        }
    }
}

/// Pure state machine for on-device speech model installer (`SpeechInstall.swift`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SpeechInstall {
    states: BTreeMap<String, SpeechModelState>,
    working: Option<String>,
}

impl SpeechInstall {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn preview(ready: &[&str], downloading: Option<(&str, f64)>) -> Self {
        let mut s = Self::new();
        for m in LocalSpeechModel::ALL {
            let status = if ready.contains(&m.id) { "ready" } else { "missing" };
            s.status_line(&format!("{} {status}", m.id));
        }
        if let Some((id, progress)) = downloading
            && s.begin(id)
        {
            s.install_line(&format!("progress {progress}"));
        }
        s
    }

    pub fn state(&self, id: &str) -> SpeechModelState {
        self.states.get(id).cloned().unwrap_or(SpeechModelState::Checking)
    }

    pub fn working(&self) -> Option<&str> {
        self.working.as_deref()
    }

    pub fn installed(&self) -> Vec<&'static str> {
        LocalSpeechModel::ALL
            .into_iter()
            .filter(|m| self.states.get(m.id) == Some(&SpeechModelState::Ready))
            .map(|m| m.id)
            .collect()
    }

    pub fn status_line(&mut self, line: &str) {
        let mut parts = line.split_whitespace();
        let Some(id) = parts.next() else { return };
        let Some(st_raw) = parts.next() else { return };
        if parts.next().is_some() {
            return;
        }
        if LocalSpeechModel::named(id).is_none() || self.working.as_deref() == Some(id) {
            return;
        }
        if let Some(st) = SpeechModelState::parse_line(st_raw) {
            self.states.insert(id.to_string(), st);
        }
    }

    pub fn begin(&mut self, id: &str) -> bool {
        if self.working.is_some()
            || LocalSpeechModel::named(id).is_none()
            || self.states.get(id) == Some(&SpeechModelState::Ready)
        {
            return false;
        }
        self.working = Some(id.to_string());
        self.states.insert(id.to_string(), SpeechModelState::Downloading(0.0));
        true
    }

    pub fn install_line(&mut self, line: &str) {
        let Some(id) = self.working.clone() else { return };
        let Some(next) = SpeechModelState::parse_line(line) else {
            return;
        };
        if let (SpeechModelState::Downloading(p), Some(SpeechModelState::Downloading(before))) =
            (&next, self.states.get(&id))
            && p < before
        {
            return;
        }
        self.states.insert(id, next);
    }

    pub fn ended(&mut self) -> Option<String> {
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

    pub fn cancel(&mut self) {
        if let Some(id) = self.working.take() {
            self.states.insert(id, SpeechModelState::Missing);
        }
    }

    pub fn removed(&mut self, id: &str) {
        if self.working.as_deref() != Some(id) {
            self.states.insert(id.to_string(), SpeechModelState::Missing);
        }
    }

    pub fn progress(&self, id: &str) -> Option<f64> {
        match self.state(id) {
            SpeechModelState::Downloading(p) => Some(p),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReplyVoiceEngine {
    #[default]
    System,
    OpenAi,
}

// ============================================================================
// 6. Practice Stage (`168px`, 6-phase `GuidePhase`) & Demo Run State
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
pub enum GuidePhase {
    #[default]
    Idle = 0,
    Asked = 1,
    ClickField = 2,
    Typing = 3,
    PressSearch = 4,
    Done = 5,
}

impl GuidePhase {
    pub const ALL: [Self; 6] = [
        Self::Idle,
        Self::Asked,
        Self::ClickField,
        Self::Typing,
        Self::PressSearch,
        Self::Done,
    ];

    pub const SCRIPT: [Self; 5] = [
        Self::Asked,
        Self::ClickField,
        Self::Typing,
        Self::PressSearch,
        Self::Done,
    ];

    pub fn running(self) -> bool {
        !matches!(self, Self::Idle | Self::Done)
    }

    pub fn phase_duration_ms(reduce_motion: bool) -> u64 {
        if reduce_motion { 700 } else { 1100 }
    }

    pub fn next_in_script(self) -> Option<Self> {
        match self {
            Self::Idle => Some(Self::Asked),
            Self::Asked => Some(Self::ClickField),
            Self::ClickField => Some(Self::Typing),
            Self::Typing => Some(Self::PressSearch),
            Self::PressSearch => Some(Self::Done),
            Self::Done => None,
        }
    }

    pub fn caption(self) -> &'static str {
        match self {
            Self::Idle => "Watch it search a practice app.",
            Self::Asked => "You said: search the directory for Jev.",
            Self::ClickField => "Clicking the search field",
            Self::Typing => "Typing Jev",
            Self::PressSearch => "Pressing Search",
            Self::Done => "Done. Your pointer never moved.",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuddyVisualState {
    Idle,
    Thinking,
    Working,
    Done,
}

/// 2D rectangle in logical DIPs (origin top-left).
#[derive(Debug, Clone, Copy, PartialEq)]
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

    pub fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }
}

/// Exact `PracticeStage` geometry (`720 x 168`, 1:1 `OnboardingArt.swift`).
pub struct PracticeStage;

impl PracticeStage {
    pub const CARD: Rect = Rect::new(150.0, 22.0, 380.0, 126.0);
    pub const FIELD_TARGET: (f32, f32) = (150.0 + 16.0 + 150.0, 22.0 + 14.0 + 17.0 + 10.0 + 14.0);
    pub const SEARCH_TARGET: (f32, f32) = (150.0 + 16.0 + 230.0 + 8.0 + 66.0, 22.0 + 14.0 + 17.0 + 10.0 + 20.0);
    pub const REST_TARGET: (f32, f32) = (610.0, 116.0);

    pub fn query(phase: GuidePhase) -> &'static str {
        if phase >= GuidePhase::Typing { "Jev" } else { "" }
    }

    pub fn result(phase: GuidePhase) -> &'static str {
        if phase == GuidePhase::Done {
            "Results for Jev: Jev Lindqvist"
        } else {
            "No search yet"
        }
    }

    pub fn target(phase: GuidePhase) -> (f32, f32) {
        match phase {
            GuidePhase::Idle | GuidePhase::Asked => Self::REST_TARGET,
            GuidePhase::ClickField | GuidePhase::Typing => Self::FIELD_TARGET,
            GuidePhase::PressSearch | GuidePhase::Done => Self::SEARCH_TARGET,
        }
    }

    pub fn buddy_state(phase: GuidePhase) -> BuddyVisualState {
        match phase {
            GuidePhase::Idle => BuddyVisualState::Idle,
            GuidePhase::Asked => BuddyVisualState::Thinking,
            GuidePhase::ClickField | GuidePhase::Typing | GuidePhase::PressSearch => BuddyVisualState::Working,
            GuidePhase::Done => BuddyVisualState::Done,
        }
    }

    /// Smoothly eases companion Buddy coordinates between two phase targets (`progress` in `0.0..=1.0`).
    pub fn interpolated_target(from: (f32, f32), to: (f32, f32), progress: f32) -> (f32, f32) {
        let t = progress.clamp(0.0, 1.0);
        let eased = 1.0 - (1.0 - t).powi(3);
        (from.0 + (to.0 - from.0) * eased, from.1 + (to.1 - from.1) * eased)
    }

    /// Progressive query text during `GuidePhase::Typing` (`""` -> `"J"` -> `"Je"` -> `"Jev"`).
    pub fn typed_query(phase: GuidePhase, progress: f32) -> &'static str {
        match phase {
            GuidePhase::Idle | GuidePhase::Asked | GuidePhase::ClickField => "",
            GuidePhase::Typing => {
                let p = progress.clamp(0.0, 1.0);
                if p < 0.25 {
                    ""
                } else if p < 0.55 {
                    "J"
                } else if p < 0.80 {
                    "Je"
                } else {
                    "Jev"
                }
            }
            GuidePhase::PressSearch | GuidePhase::Done => "Jev",
        }
    }
}

/// Editable text fields in the Onboarding window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OnboardingTextField {
    ApiKey,
    Model,
    LocalBaseUrl,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum DemoRunState {
    #[default]
    Idle,
    Running,
    Done {
        planned: usize,
        said: String,
    },
    Failed(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OnboardingMode {
    #[default]
    Background,
    Guide,
}

impl OnboardingMode {
    pub fn to_wire_mode(self) -> Mode {
        match self {
            Self::Background => Mode::Background,
            Self::Guide => Mode::Guide,
        }
    }
}

// ============================================================================
// 7. Interactive OnboardingState Controller
// ============================================================================

/// Complete onboarding controller state (OS-neutral, testable, drives both UI & `--self-test`).
#[derive(Debug, Clone)]
pub struct OnboardingState {
    pub flow: OnboardingFlow,
    pub onboarded: bool,
    pub onboarding_resume_step: Option<String>,

    // Model / brain config
    pub provider: String,
    pub model: String,
    pub provider_before_chatgpt: Option<String>,
    pub model_before_chatgpt: Option<String>,
    pub local_base_url: Option<String>,
    pub auto_start_brain: bool,
    pub brain_url: String,
    pub session_open: bool,
    pub brain_running: bool,
    pub saved_keys: BTreeSet<String>,
    pub key_draft: KeyDraft,
    pub key_check: KeyCheckPhase,
    pub manual_open: Option<bool>,
    pub agent_accounts: BTreeMap<AgentCli, AgentAccountStatus>,
    pub chatgpt_sign_in: ChatGptSignIn,
    pub chatgpt_sign_in_flow: ChatGptSignInFlow,

    // Disclosure / privacy
    pub capture_mode: CaptureScopeChoice,
    pub private_app: String,
    pub running_apps: Vec<String>,
    pub consent: DisclosureConsent,
    pub needs_disclosure: bool,
    pub disclosure_requests: usize,

    // Permissions
    pub permissions: WindowsPermissions,
    pub preview_grants: Option<[bool; 3]>,

    // Voice & shortcuts
    pub talk_shortcut: ShortcutBinding,
    pub open_shortcut: Option<ShortcutBinding>,
    pub open_shortcut_note: Option<String>,
    pub shortcut_recorder: ShortcutRecorder,
    pub ptt_testing: bool,
    pub mic_test_dbfs: f32,
    pub speech_install: SpeechInstall,
    pub speech_available: bool,
    pub speech_needs_runtime: bool,
    pub speech_model: String,
    pub speech_language: String,
    pub voice_on: bool,
    pub voice_engine: ReplyVoiceEngine,

    // Practice & startup
    pub guide_phase: GuidePhase,
    pub mode: OnboardingMode,
    pub confirm_risky: bool,
    pub launch_at_sign_in: bool,
    pub launch_note: Option<String>,
    pub memory_enabled: bool,
    pub reduce_motion: bool,

    // First look & dry-run state
    pub first_look_active: bool,
    pub first_look_state: DemoRunState,
    pub first_look_ms: Option<u64>,
    pub demo_state: DemoRunState,
    pub demo_instant: bool,
    pub forced_mode: Option<Mode>,
    pub pending_text: Vec<String>,
    pub brain_note: Option<String>,

    // Side-effect counters (for deterministic parity tests & host integration)
    pub brain_restarts: usize,
    pub brain_stops: usize,
    pub connect_attempts: usize,
    pub last_settings_uri_opened: Option<String>,
    pub test_replies_played: usize,

    // Interactive focus, hover-diff & 60 Hz animation state
    pub focused_field: Option<OnboardingTextField>,
    pub field_selected_all: bool,
    pub hover_id: Option<String>,
    pub guide_phase_started_ms: Option<u64>,
    pub guide_phase_progress: f32,
    pub guide_prev_target: Option<(f32, f32)>,
    pub first_look_started_ms: Option<u64>,
    pub first_look_progress: f32,
}

impl Default for OnboardingState {
    fn default() -> Self {
        Self::new_first_run()
    }
}

impl OnboardingState {
    pub fn new_first_run() -> Self {
        let mut speech_install = SpeechInstall::new();
        for m in LocalSpeechModel::ALL {
            speech_install.status_line(&format!("{} missing", m.id));
        }
        Self {
            flow: OnboardingFlow::new(OnboardingStep::Agent),
            onboarded: false,
            onboarding_resume_step: Some(OnboardingStep::Agent.key().into()),

            provider: "OpenAI".into(),
            model: "gpt-6-luna".into(),
            provider_before_chatgpt: None,
            model_before_chatgpt: None,
            local_base_url: None,
            auto_start_brain: true,
            brain_url: "ws://127.0.0.1:8765/v1/session".into(),
            session_open: false,
            brain_running: false,
            saved_keys: BTreeSet::new(),
            key_draft: KeyDraft::default(),
            key_check: KeyCheckPhase::Idle,
            manual_open: None,
            agent_accounts: BTreeMap::new(),
            chatgpt_sign_in: ChatGptSignIn::Missing,
            chatgpt_sign_in_flow: ChatGptSignInFlow::Idle,

            capture_mode: CaptureScopeChoice::WholeScreen,
            private_app: String::new(),
            running_apps: vec!["Microsoft Edge".into(), "Notepad".into(), "Windows Terminal".into()],
            consent: DisclosureConsent::default(),
            needs_disclosure: false,
            disclosure_requests: 0,

            permissions: WindowsPermissions::default(),
            preview_grants: None,

            talk_shortcut: ShortcutBinding::default_talk(),
            open_shortcut: Some(ShortcutBinding::default_open()),
            open_shortcut_note: None,
            shortcut_recorder: ShortcutRecorder::default(),
            ptt_testing: false,
            mic_test_dbfs: -90.0,
            speech_install,
            speech_available: true,
            speech_needs_runtime: false,
            speech_model: String::new(),
            speech_language: String::new(),
            voice_on: false,
            voice_engine: ReplyVoiceEngine::System,

            guide_phase: GuidePhase::Idle,
            mode: OnboardingMode::Background,
            confirm_risky: true,
            launch_at_sign_in: false,
            launch_note: None,
            memory_enabled: false,
            reduce_motion: false,

            first_look_active: false,
            first_look_state: DemoRunState::Idle,
            first_look_ms: None,
            demo_state: DemoRunState::Idle,
            demo_instant: false,
            forced_mode: None,
            pending_text: Vec::new(),
            brain_note: None,

            brain_restarts: 0,
            brain_stops: 0,
            connect_attempts: 0,
            last_settings_uri_opened: None,
            test_replies_played: 0,

            focused_field: None,
            field_selected_all: false,
            hover_id: None,
            guide_phase_started_ms: None,
            guide_phase_progress: 1.0,
            guide_prev_target: None,
            first_look_started_ms: None,
            first_look_progress: 0.0,
        }
    }

    /// Resumes a first run after crash/relaunch (e.g. after Windows permission restart).
    pub fn resume_first_run(
        saved_step: Option<&str>,
        consent: DisclosureConsent,
        permissions: WindowsPermissions,
    ) -> Self {
        let mut s = Self::new_first_run();
        s.consent = consent;
        s.permissions = permissions;
        let facts = s.facts();
        s.flow = OnboardingFlow::resume(saved_step, facts);
        s.remember_step();
        s
    }

    /// "Run onboarding again" (Settings > General): starts fresh at Agent,
    /// KEEPING existing consent unless provider changes to an uncovered company!
    pub fn rerun_onboarding(&mut self) {
        self.onboarded = true;
        self.flow = OnboardingFlow::new(OnboardingStep::Agent);
        self.guide_phase = GuidePhase::Idle;
        self.guide_phase_started_ms = None;
        self.guide_phase_progress = 1.0;
        self.guide_prev_target = None;
        self.first_look_started_ms = None;
        self.first_look_progress = 0.0;
        self.key_check = KeyCheckPhase::Idle;
        self.key_draft = KeyDraft::default();
        self.manual_open = None;
        self.focused_field = None;
        self.field_selected_all = false;
        self.hover_id = None;
        self.shortcut_recorder.cancel();
        self.ptt_testing = false;
    }

    pub fn remember_step(&mut self) {
        if !self.onboarded {
            self.onboarding_resume_step = Some(self.flow.step().key().into());
        }
    }

    pub fn chosen_provider(&self) -> ProviderInfo {
        provider_by_name(&self.provider)
    }

    pub fn key_is_saved(&self, account: &str) -> bool {
        self.saved_keys.contains(account)
    }

    pub fn has_key(&self) -> bool {
        match self.chosen_provider().key_account {
            Some(acc) => self.key_is_saved(acc),
            None => true,
        }
    }

    pub fn voice_stays_local(&self) -> bool {
        !self.speech_model.is_empty() && LocalSpeechModel::named(&self.speech_model).is_some()
    }

    pub fn shown_recipients(&self) -> Vec<String> {
        disclosure_recipients(
            &self.provider,
            Some(&self.model),
            None,
            self.key_is_saved("OPENAI_API_KEY"),
            self.local_base_url.as_deref(),
            self.voice_stays_local(),
        )
    }

    pub fn disclosure_accepted(&self) -> bool {
        self.consent.covers(&self.shown_recipients())
    }

    pub fn disclosure_text(&self) -> String {
        first_run_disclosure(&self.shown_recipients(), self.voice_stays_local(), self.memory_enabled)
    }

    pub fn disclosure_new_line(&self) -> Option<String> {
        self.consent.accepted()?;
        let unaccepted = self.consent.unaccepted(&self.shown_recipients());
        new_recipients_line(&unaccepted)
    }

    pub fn shared_app(&self) -> Option<&str> {
        let trimmed = self.private_app.trim();
        if trimmed.is_empty() { None } else { Some(trimmed) }
    }

    pub fn sending_text(&self) -> String {
        disclosure_indicator(
            self.capture_mode,
            self.shared_app(),
            &self.shown_recipients(),
            self.voice_stays_local(),
        )
    }

    pub fn grants(&self) -> [bool; 3] {
        self.preview_grants.unwrap_or_else(|| self.permissions.grants())
    }

    pub fn granted_count(&self) -> usize {
        self.grants().into_iter().filter(|&g| g).count()
    }

    pub fn facts(&self) -> OnboardingFacts {
        OnboardingFacts::new(self.disclosure_accepted(), self.granted_count() == 3)
    }

    pub fn checking_accounts(&self) -> bool {
        self.agent_accounts.is_empty() || self.agent_accounts.values().any(|s| *s == AgentAccountStatus::Checking)
    }

    pub fn signed_in_clis(&self) -> Vec<AgentCli> {
        AgentCli::ALL
            .into_iter()
            .filter(|cli| {
                self.agent_accounts
                    .get(cli)
                    .copied()
                    .is_some_and(AgentAccountStatus::is_signed_in)
            })
            .collect()
    }

    pub fn show_manual(&self) -> bool {
        let is_manual = MANUAL_PROVIDERS.iter().any(|(v, _)| *v == self.provider);
        self.manual_open
            .unwrap_or((self.signed_in_clis().is_empty() && !self.checking_accounts()) || (is_manual && self.has_key()))
    }

    pub fn data_line(&self, provider: &str) -> String {
        let model = if provider == self.provider {
            self.model.as_str()
        } else {
            provider_by_name(provider).default_model
        };
        let r = disclosure_recipients(
            provider,
            Some(model),
            None,
            self.key_is_saved("OPENAI_API_KEY"),
            self.local_base_url.as_deref(),
            self.voice_stays_local(),
        );
        if r.is_empty() {
            "Data stays on this PC".into()
        } else {
            format!("Data goes to {}", disclosure_list(&r))
        }
    }

    pub fn first_look_available(&self) -> bool {
        OnboardingFlow::first_look_allowed(self.auto_start_brain, &self.brain_url, self.session_open)
    }

    /// Brain provider spec for launched brain: Demo during first look, otherwise chosen provider.
    pub fn brain_provider_spec(&self) -> String {
        if self.first_look_active {
            provider_spec(OnboardingFlow::FIRST_LOOK_PROVIDER, "")
        } else {
            provider_spec(&self.provider, &self.model)
        }
    }

    /// Key accounts read for launched brain: empty during first look (zero Credential Manager reads).
    pub fn brain_key_accounts(&self) -> Vec<&'static str> {
        if self.first_look_active {
            return Vec::new();
        }
        let mut out = Vec::new();
        if let Some(acc) = self.chosen_provider().key_account {
            out.push(acc);
        }
        if !out.contains(&"OPENAI_API_KEY") {
            out.push("OPENAI_API_KEY");
        }
        out
    }

    pub fn effective_mode(&self) -> Mode {
        let requested = self.forced_mode.unwrap_or_else(|| self.mode.to_wire_mode());
        effective_mode(requested, &self.provider, false)
    }

    pub fn primary_title(&self) -> &'static str {
        match self.flow.step() {
            OnboardingStep::Share => "I understand",
            OnboardingStep::Practice => "Done",
            _ => "Continue",
        }
    }

    /// Primary button guard: Private mode MUST select a running app before `"I understand"`;
    /// Practice `"Done"` requires `flow.can_finish(facts)`.
    pub fn primary_enabled(&self) -> bool {
        match self.flow.step() {
            OnboardingStep::Share => {
                !(self.capture_mode == CaptureScopeChoice::PrivateApp && self.shared_app().is_none())
            }
            OnboardingStep::Practice => self.flow.can_finish(self.facts()),
            _ => true,
        }
    }

    pub fn primary_hint(&self) -> String {
        match self.flow.step() {
            OnboardingStep::Share => {
                "Agrees to what is sent and to whom, then goes on. Nothing is sent before this.".into()
            }
            OnboardingStep::Practice => "Finishes setup. You can change all of this in Settings.".into(),
            OnboardingStep::Permissions => "Goes to Voice".into(),
            _ => {
                let mut f = self.flow.clone();
                if f.next(self.facts()) {
                    format!("Goes to {}", f.step().name())
                } else {
                    "Goes to the next step".into()
                }
            }
        }
    }

    pub fn skip_hint(&self) -> String {
        match self.flow.skip_target(self.facts()) {
            Some(target) => format!("Keeps the defaults and goes to {}", target.name()),
            None => "Keeps the defaults and finishes setup".into(),
        }
    }

    pub fn footer_note(&self) -> Option<String> {
        match self.flow.step() {
            OnboardingStep::Permissions => Some(format!("{} of 3 allowed", self.granted_count())),
            OnboardingStep::Practice if !self.flow.can_finish(self.facts()) => {
                Some("Agree to what is sent first".into())
            }
            _ => None,
        }
    }

    pub fn page_copy(&self) -> (&'static str, &'static str) {
        match self.flow.step() {
            OnboardingStep::Agent => (
                "Pick your agent",
                "It plans every step. Use an account already on this PC, or set one up.",
            ),
            OnboardingStep::Share => ("What leaves your computer", "Nothing leaves your PC until you agree."),
            OnboardingStep::Permissions => {
                if self.granted_count() == 3 {
                    (
                        "All allowed",
                        "Freefall can see, hear and act. Nothing more to do here.",
                    )
                } else {
                    (
                        "Let Freefall see, hear and act",
                        "Allowed ones fold away. Check Windows readiness and microphone access below.",
                    )
                }
            }
            OnboardingStep::Voice => (
                "Voice & Shortcuts",
                "Test your hold-to-talk shortcut or install an on-device speech model.",
            ),
            OnboardingStep::Practice => (
                "Try it safely",
                "Optional. A practice app, right here; nothing on your PC is touched.",
            ),
        }
    }

    pub fn first_look_line(&self) -> Option<String> {
        match &self.first_look_state {
            DemoRunState::Idle => None,
            DemoRunState::Running => Some(
                self.brain_note
                    .clone()
                    .unwrap_or_else(|| "Starting Freefall on this PC".into()),
            ),
            DemoRunState::Done { .. } => {
                let time = self.first_look_ms.map(|ms| format!(" in {ms} ms")).unwrap_or_default();
                Some(format!(
                    "Done{time}: \u{201C}{INSTANT_DEMO_TEXT}\u{201D} became a scroll, with no model. Dry run, nothing moved."
                ))
            }
            DemoRunState::Failed(why) => Some(why.clone()),
        }
    }

    pub fn demo_line(&self) -> Option<String> {
        match &self.demo_state {
            DemoRunState::Idle => None,
            DemoRunState::Running => Some(
                self.brain_note
                    .clone()
                    .unwrap_or_else(|| "Planning on your screen".into()),
            ),
            DemoRunState::Done { planned, .. } => {
                if self.demo_instant {
                    Some("Ran instantly. Dry run, nothing moved.".into())
                } else {
                    let plural = if *planned == 1 { "" } else { "s" };
                    Some(format!("Planned {planned} step{plural}. Nothing was clicked."))
                }
            }
            DemoRunState::Failed(why) => Some(why.clone()),
        }
    }

    pub fn speech_note(&self) -> &'static str {
        if self.speech_model.is_empty() {
            "Nothing downloads until you pick a model. You can continue without one and pick it later in Settings > Voice."
        } else {
            "Your voice stays on this PC, so Live mode stays off. The text of what you say still goes to your model."
        }
    }

    pub fn voice_note(&self) -> &'static str {
        if self.voice_engine == ReplyVoiceEngine::System {
            "Spoken on this PC. Nothing leaves it."
        } else if self.key_is_saved("OPENAI_API_KEY") {
            "Each reply's text goes to OpenAI."
        } else {
            "Needs an OpenAI key. Until then it speaks on this PC."
        }
    }

    // --- State mutations & guards ---

    pub fn use_demo_model(&mut self) {
        self.provider = "Demo".into();
        self.model = provider_by_name("Demo").default_model.into();
    }

    pub fn set_use_chatgpt_plan(&mut self, on: bool) {
        let currently_on = self.provider == CHATGPT_PROVIDER_NAME;
        if on == currently_on {
            return;
        }
        if on {
            self.provider_before_chatgpt = Some(self.provider.clone());
            self.model_before_chatgpt = Some(self.model.clone());
            self.provider = CHATGPT_PROVIDER_NAME.into();
            self.model = provider_by_name(CHATGPT_PROVIDER_NAME).default_model.into();
        } else {
            let prev = self.provider_before_chatgpt.as_deref();
            let restored = match prev {
                Some(p)
                    if PROVIDERS.iter().any(|info| info.name == p)
                        && !provider_by_name(p).scripted()
                        && p != CHATGPT_PROVIDER_NAME =>
                {
                    p
                }
                _ => "OpenRouter",
            };
            self.provider = restored.into();
            self.model = if prev == Some(restored) {
                self.model_before_chatgpt
                    .clone()
                    .unwrap_or_else(|| provider_by_name(restored).default_model.into())
            } else {
                provider_by_name(restored).default_model.into()
            };
        }
        self.apply_brain_settings();
    }

    /// Switches provider and applies change to running brain (never connects before consent!).
    pub fn choose_model(&mut self, name: &str) {
        if name == CHATGPT_PROVIDER_NAME {
            self.set_use_chatgpt_plan(true);
            return;
        }
        if self.provider == name {
            return;
        }
        if name == "Demo" {
            self.use_demo_model();
        } else {
            let p = provider_by_name(name);
            self.provider = p.name.into();
            self.model = p.default_model.into();
        }
        self.key_draft = KeyDraft::default();
        self.key_check = KeyCheckPhase::Idle;
        self.focused_field = None;
        self.field_selected_all = false;
        self.apply_brain_settings();
    }

    pub fn apply_brain_settings(&mut self) {
        if !self.disclosure_accepted() && !self.first_look_active {
            if self.brain_running {
                self.brain_running = false;
                self.brain_stops += 1;
            }
            return;
        }
        match settings_change(self.brain_running, self.session_open) {
            SettingsChange::Nothing => {}
            SettingsChange::Reconnect => {
                self.connect_if_allowed();
            }
            SettingsChange::Restart => {
                self.brain_running = false;
                self.brain_stops += 1;
                self.brain_restarts += 1;
                self.connect_if_allowed();
            }
        }
    }

    pub fn connect_if_allowed(&mut self) -> bool {
        if !self.disclosure_accepted() && !self.first_look_active {
            self.needs_disclosure = true;
            self.disclosure_requests += 1;
            return false;
        }
        if self.first_look_active && !OnboardingFlow::first_look_allowed(self.auto_start_brain, &self.brain_url, false)
        {
            self.first_look_state = DemoRunState::Failed(
                "The first look needs Freefall to start its own brain on this PC (Settings > Brain).".into(),
            );
            self.end_first_look();
            return false;
        }
        self.connect_attempts += 1;
        true
    }

    /// Begins the zero-key, zero-capture `"scroll down"` dry-run preview before disclosure.
    pub fn begin_first_look(&mut self) -> bool {
        if !self.first_look_available() || self.first_look_active {
            return false;
        }
        self.first_look_active = true;
        self.first_look_state = DemoRunState::Running;
        self.first_look_ms = None;
        self.first_look_started_ms = None;
        self.first_look_progress = 0.0;
        self.forced_mode = Some(Mode::DryRun);
        self.pending_text = vec![INSTANT_DEMO_TEXT.into()];
        self.connect_if_allowed()
    }

    pub fn finish_first_look(&mut self, ok: bool, elapsed_ms: u64, error: Option<String>) {
        if !self.first_look_active {
            return;
        }
        self.first_look_ms = Some(elapsed_ms);
        self.first_look_state = if ok {
            DemoRunState::Done {
                planned: 0,
                said: String::new(),
            }
        } else {
            DemoRunState::Failed(error.unwrap_or_else(|| "The first look stopped before it finished.".into()))
        };
        self.end_first_look();
    }

    pub fn stop_first_look(&mut self, why: &str) {
        if !self.first_look_active {
            return;
        }
        self.first_look_state = DemoRunState::Failed(why.into());
        self.end_first_look();
    }

    fn end_first_look(&mut self) {
        self.first_look_active = false;
        self.first_look_started_ms = None;
        self.first_look_progress = 0.0;
        self.forced_mode = None;
        self.pending_text.clear();
        self.session_open = false;
        if !self.disclosure_accepted() && self.brain_running {
            self.brain_running = false;
            self.brain_stops += 1;
        }
    }

    /// Requests a dry run on the user's own screen (enforces disclosure gate!).
    pub fn request_dry_run(&mut self, instant: bool) -> bool {
        if !instant
            && let Some(acc) = self.chosen_provider().key_account
            && !self.key_is_saved(acc)
        {
            self.demo_state = DemoRunState::Failed(format!(
                "{} needs a key. Paste it in Settings > Models. Or go back and pick the Demo model.",
                self.chosen_provider().name
            ));
            return false;
        }
        self.demo_state = DemoRunState::Running;
        self.demo_instant = instant;
        self.forced_mode = Some(Mode::DryRun);
        self.pending_text = vec![if instant {
            INSTANT_DEMO_TEXT.into()
        } else {
            "Find the most obvious button on screen and say what it does. Dry run: do not change anything.".into()
        }];
        self.connect_if_allowed()
    }

    /// "I understand": records accepted recipients and resumes any pending connection.
    pub fn accept_disclosure(&mut self) {
        let wanted = self.needs_disclosure;
        let recipients = self.shown_recipients();
        self.consent.accept(&recipients);
        self.needs_disclosure = false;
        if wanted || !self.pending_text.is_empty() || self.demo_state == DemoRunState::Running {
            self.connect_if_allowed();
        }
    }

    pub fn apply_key_check_verdict(&mut self, verdict: KeyCheckVerdict) {
        self.key_check = KeyCheckPhase::Done(verdict);
        if verdict.saves() {
            self.commit_draft_key();
        }
    }

    pub fn save_key_without_checking(&mut self) {
        if self.key_draft.can_save() {
            self.commit_draft_key();
            if self.has_key() {
                self.key_check = KeyCheckPhase::Done(KeyCheckVerdict::NotVerified);
            }
        }
    }

    fn commit_draft_key(&mut self) {
        let Some(account) = self.chosen_provider().key_account else {
            return;
        };
        if !self.key_draft.can_save() {
            return;
        }
        self.saved_keys.insert(account.to_string());
        self.key_draft.clear_saved();
        self.apply_brain_settings();
    }

    pub fn start_guide(&mut self) {
        self.guide_prev_target = Some(PracticeStage::target(self.guide_phase));
        self.guide_phase = GuidePhase::Asked;
        self.guide_phase_started_ms = None;
        self.guide_phase_progress = 0.0;
    }

    pub fn advance_guide_phase(&mut self) -> bool {
        let Some(next) = self.guide_phase.next_in_script() else {
            return false;
        };
        self.guide_prev_target = Some(PracticeStage::target(self.guide_phase));
        self.guide_phase = next;
        self.guide_phase_started_ms = None;
        self.guide_phase_progress = if next == GuidePhase::Done { 1.0 } else { 0.0 };
        true
    }

    /// Current companion Buddy coordinates on the PracticeStage (smoothly eased during 60 Hz flight).
    pub fn practice_buddy_pos(&self) -> (f32, f32) {
        let to = PracticeStage::target(self.guide_phase);
        if self.reduce_motion || self.guide_phase_progress >= 1.0 {
            return to;
        }
        let from = self.guide_prev_target.unwrap_or(to);
        PracticeStage::interpolated_target(from, to, self.guide_phase_progress)
    }

    /// Advances active `"See it work first"` preview and `PracticeStage` 6-phase companion flight
    /// smoothly at 60 Hz. Returns `true` ONLY while an animation is active and needs a repaint.
    pub fn tick_animation(&mut self, now_ms: u64) -> bool {
        let mut active = false;

        if self.first_look_active {
            let started = *self.first_look_started_ms.get_or_insert(now_ms);
            let elapsed = now_ms.saturating_sub(started);
            self.first_look_progress = ((elapsed % 1200) as f32) / 1200.0;
            active = true;
        }

        if self.guide_phase.running() {
            let started = *self.guide_phase_started_ms.get_or_insert(now_ms);
            let dur = GuidePhase::phase_duration_ms(self.reduce_motion).max(1);
            let elapsed = now_ms.saturating_sub(started);
            if elapsed >= dur {
                self.guide_prev_target = Some(PracticeStage::target(self.guide_phase));
                if let Some(next) = self.guide_phase.next_in_script() {
                    self.guide_phase = next;
                    if next.running() {
                        self.guide_phase_started_ms = Some(now_ms);
                        self.guide_phase_progress = 0.0;
                    } else {
                        self.guide_phase_started_ms = None;
                        self.guide_phase_progress = 1.0;
                    }
                }
            } else {
                self.guide_phase_progress = (elapsed as f32 / dur as f32).clamp(0.0, 1.0);
            }
            active = true;
        }

        active
    }

    /// Text fields currently rendered and focusable on the active onboarding page.
    pub fn visible_text_fields(&self) -> Vec<OnboardingTextField> {
        if self.flow.step() != OnboardingStep::Agent || !self.show_manual() {
            return Vec::new();
        }
        let is_manual_provider = MANUAL_PROVIDERS.iter().any(|(v, _)| *v == self.provider);
        if !is_manual_provider {
            return Vec::new();
        }
        let mut fields = Vec::new();
        if self.provider != "Local"
            && self.chosen_provider().key_account.is_some()
            && (!self.has_key() || self.key_draft.replacing)
        {
            fields.push(OnboardingTextField::ApiKey);
        }
        fields.push(OnboardingTextField::Model);
        if self.provider == "Local" {
            fields.push(OnboardingTextField::LocalBaseUrl);
        }
        fields
    }

    /// Focuses or blurs an onboarding text field. Returns `true` when focus changes.
    pub fn focus_field(&mut self, field: Option<OnboardingTextField>) -> bool {
        let resolved = field.filter(|f| self.visible_text_fields().contains(f));
        if self.focused_field != resolved || self.field_selected_all {
            self.focused_field = resolved;
            self.field_selected_all = false;
            true
        } else {
            false
        }
    }

    fn focused_field_mut(&mut self) -> Option<(OnboardingTextField, &mut String)> {
        let field = self.focused_field?;
        if !self.visible_text_fields().contains(&field) {
            self.focused_field = None;
            self.field_selected_all = false;
            return None;
        }
        match field {
            OnboardingTextField::ApiKey => Some((field, &mut self.key_draft.value)),
            OnboardingTextField::Model => Some((field, &mut self.model)),
            OnboardingTextField::LocalBaseUrl => {
                let s = self.local_base_url.get_or_insert_with(String::new);
                Some((field, s))
            }
        }
    }

    fn normalize_empty_base_url(&mut self) {
        if self.local_base_url.as_deref().is_some_and(|s| s.trim().is_empty()) {
            self.local_base_url = None;
        }
    }

    /// Inserts a printable character into the focused text field.
    pub fn on_char(&mut self, ch: char) -> bool {
        if ch.is_control() {
            return false;
        }
        let selected_all = self.field_selected_all;
        let Some((field, buf)) = self.focused_field_mut() else {
            return false;
        };
        if selected_all {
            buf.clear();
        }
        buf.push(ch);
        self.field_selected_all = false;
        if field == OnboardingTextField::ApiKey {
            self.key_draft.save_failed = false;
            self.key_check = KeyCheckPhase::Idle;
        }
        true
    }

    /// Deletes the selected text or last character in the focused text field.
    pub fn on_backspace(&mut self) -> bool {
        let selected_all = self.field_selected_all;
        let Some((field, buf)) = self.focused_field_mut() else {
            return false;
        };
        let changed = if selected_all {
            let had = !buf.is_empty();
            buf.clear();
            had
        } else {
            buf.pop().is_some()
        };
        self.field_selected_all = false;
        if changed {
            if field == OnboardingTextField::ApiKey {
                self.key_draft.save_failed = false;
                self.key_check = KeyCheckPhase::Idle;
            } else if field == OnboardingTextField::LocalBaseUrl {
                self.normalize_empty_base_url();
            }
        }
        changed
    }

    /// Clears the selection on Delete when all text is selected in the focused field.
    pub fn on_delete(&mut self) -> bool {
        if !self.field_selected_all {
            return false;
        }
        let Some((field, buf)) = self.focused_field_mut() else {
            return false;
        };
        let changed = !buf.is_empty();
        buf.clear();
        self.field_selected_all = false;
        if changed {
            if field == OnboardingTextField::ApiKey {
                self.key_draft.save_failed = false;
                self.key_check = KeyCheckPhase::Idle;
            } else if field == OnboardingTextField::LocalBaseUrl {
                self.normalize_empty_base_url();
            }
        }
        changed
    }

    /// Pastes clipboard text (`Ctrl+V`) into the focused text field (stripping control/newline chars).
    pub fn on_paste(&mut self, text: &str) -> bool {
        let sanitized: String = text.chars().filter(|c| !c.is_control()).collect();
        if sanitized.is_empty() {
            return false;
        }
        let selected_all = self.field_selected_all;
        let Some((field, buf)) = self.focused_field_mut() else {
            return false;
        };
        if selected_all {
            buf.clear();
        }
        if field == OnboardingTextField::ApiKey {
            buf.push_str(sanitized.trim());
        } else {
            buf.push_str(&sanitized);
        }
        self.field_selected_all = false;
        if field == OnboardingTextField::ApiKey {
            self.key_draft.save_failed = false;
            self.key_check = KeyCheckPhase::Idle;
        }
        true
    }

    /// Selects all text in the focused text field (`Ctrl+A`).
    pub fn on_select_all(&mut self) -> bool {
        let Some((_, buf)) = self.focused_field_mut() else {
            return false;
        };
        if buf.is_empty() {
            return false;
        }
        self.field_selected_all = true;
        true
    }

    /// Handles `Return`: submits API key check when ApiKey is focused, commits custom
    /// Model/Base URL, or invokes the page's primary button when no text field is focused.
    pub fn on_return(&mut self) -> bool {
        match self.focused_field {
            Some(OnboardingTextField::ApiKey) => {
                self.field_selected_all = false;
                self.dispatch(OnboardingAction::CheckAndSaveKey)
            }
            Some(OnboardingTextField::Model) => {
                self.model = self.model.trim().to_string();
                self.focused_field = None;
                self.field_selected_all = false;
                self.apply_brain_settings();
                true
            }
            Some(OnboardingTextField::LocalBaseUrl) => {
                if let Some(u) = self.local_base_url.as_mut() {
                    *u = u.trim().to_string();
                }
                self.normalize_empty_base_url();
                self.focused_field = None;
                self.field_selected_all = false;
                self.apply_brain_settings();
                true
            }
            None => self.dispatch(OnboardingAction::Primary),
        }
    }

    /// Moves keyboard focus forward (`reverse = false`) or backward (`reverse = true`) across visible fields.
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

    /// Updates hovered control ID against `scene`. Returns `true` ONLY when hovered control ID changes
    /// (suppressing redundant mouse-move repaints).
    pub fn on_mouse_move(&mut self, x: f32, y: f32, scene: &OnboardingScene) -> bool {
        let next = scene.hit_id(x, y).map(str::to_string);
        if next != self.hover_id {
            self.hover_id = next;
            true
        } else {
            false
        }
    }

    /// Records a Win32 key press while the Voice-step shortcut recorder is active.
    pub fn on_record_key(&mut self, vk: u16, ctrl: bool, shift: bool, alt: bool, win: bool) -> bool {
        if !self.shortcut_recorder.recording {
            return false;
        }
        // Ignore bare modifier keys while user is holding them to build a chord.
        if matches!(vk, 0x10..=0x12 | 0x5B..=0x5C | 0xA0..=0xA5) {
            return false;
        }
        if vk == 0x1B && !ctrl && !shift && !alt && !win {
            self.shortcut_recorder.cancel();
            return true;
        }
        let key = match vk {
            0x20 => "Space".to_string(),
            0x09 => "Tab".to_string(),
            0x0D => "Return".to_string(),
            0x1B => "Esc".to_string(),
            0x2E => "Delete".to_string(),
            0x30..=0x39 | 0x41..=0x5A => (vk as u8 as char).to_string(),
            0x70..=0x87 => format!("F{}", vk - 0x70 + 1),
            other => format!("Key{other}"),
        };
        let candidate = ShortcutBinding {
            ctrl,
            shift,
            alt,
            win,
            key,
        };
        let others: Vec<&ShortcutBinding> = self.open_shortcut.iter().collect();
        if let Some(accepted) = self.shortcut_recorder.record(candidate, &others) {
            self.talk_shortcut = accepted;
        }
        true
    }

    pub fn set_ptt_test_pcm(&mut self, samples: &[i16]) {
        self.mic_test_dbfs = pcm16_rms_dbfs(samples);
    }

    pub fn mic_test_level(&self) -> f32 {
        dbfs_to_meter_level(self.mic_test_dbfs)
    }

    pub fn press_primary(&mut self) -> bool {
        if !self.primary_enabled() {
            return false;
        }
        if self.flow.step() == OnboardingStep::Share {
            self.accept_disclosure();
        }
        let facts = self.facts();
        let moved = self.flow.next(facts);
        if moved {
            self.focused_field = None;
            self.field_selected_all = false;
            self.hover_id = None;
            if self.flow.finished() {
                self.complete();
            } else {
                self.remember_step();
            }
        }
        moved
    }

    pub fn press_back(&mut self) -> bool {
        if self.shortcut_recorder.recording {
            self.shortcut_recorder.cancel();
            return true;
        }
        let moved = self.flow.back();
        if moved {
            self.focused_field = None;
            self.field_selected_all = false;
            self.hover_id = None;
            self.remember_step();
        }
        moved
    }

    pub fn press_skip(&mut self) -> bool {
        let facts = self.facts();
        let moved = self.flow.skip(facts);
        if moved {
            self.focused_field = None;
            self.field_selected_all = false;
            self.hover_id = None;
            self.remember_step();
        }
        moved
    }

    pub fn complete(&mut self) {
        self.onboarded = true;
        self.onboarding_resume_step = None;
        self.ptt_testing = false;
        self.focused_field = None;
        self.field_selected_all = false;
        self.hover_id = None;
        self.shortcut_recorder.cancel();
    }
}

// ============================================================================
// 8. Interactive Layout, Hit-Testing, Action Dispatch & Accessibility Log
// ============================================================================

/// Every interactive action emitted by clicking controls or pressing keys in onboarding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OnboardingAction {
    RunFirstLook,
    CheckAccountsAgain,
    UseAgentCli(AgentCli),
    StartChatGptSignIn,
    CancelChatGptSignIn,
    ToggleManualSection,
    SelectProvider(String),
    FocusField(OnboardingTextField),
    BeginReplaceKey,
    CheckAndSaveKey,
    SaveKeyWithoutChecking,
    UseDemoModel,
    SelectCaptureScope(CaptureScopeChoice),
    SelectPrivateApp(String),
    OpenPermissionSettings(usize),
    ToggleShortcutRecorder,
    RestoreDefaultShortcut,
    ToggleHoldToTalkTest,
    DownloadSpeechModel(String),
    CancelSpeechDownload,
    UseSpeechModel(String),
    UseCloudSpeech,
    ToggleVoiceOn,
    SelectReplyVoiceEngine(ReplyVoiceEngine),
    PlayTestReply,
    RunPracticeGuide,
    RunScreenDryRun,
    SelectMode(OnboardingMode),
    ToggleLaunchAtSignIn,
    ToggleMemoryEnabled,
    Back,
    Skip,
    Primary,
}

impl OnboardingAction {
    /// Stable control identifier used for hover-diff tracking and accessibility diagnostics.
    pub fn control_id(&self) -> String {
        match self {
            Self::RunFirstLook => "onboarding:first_look".into(),
            Self::CheckAccountsAgain => "onboarding:check_accounts".into(),
            Self::UseAgentCli(cli) => format!("onboarding:cli:{cli:?}"),
            Self::StartChatGptSignIn => "onboarding:chatgpt_sign_in".into(),
            Self::CancelChatGptSignIn => "onboarding:chatgpt_cancel".into(),
            Self::ToggleManualSection => "onboarding:toggle_manual".into(),
            Self::SelectProvider(p) => format!("onboarding:provider:{p}"),
            Self::FocusField(f) => format!("onboarding:field:{f:?}"),
            Self::BeginReplaceKey => "onboarding:replace_key".into(),
            Self::CheckAndSaveKey => "onboarding:check_save_key".into(),
            Self::SaveKeyWithoutChecking => "onboarding:save_key_unchecked".into(),
            Self::UseDemoModel => "onboarding:use_demo".into(),
            Self::SelectCaptureScope(s) => format!("onboarding:scope:{s:?}"),
            Self::SelectPrivateApp(a) => format!("onboarding:private_app:{a}"),
            Self::OpenPermissionSettings(i) => format!("onboarding:perm:{i}"),
            Self::ToggleShortcutRecorder => "onboarding:shortcut_recorder".into(),
            Self::RestoreDefaultShortcut => "onboarding:shortcut_restore".into(),
            Self::ToggleHoldToTalkTest => "onboarding:ptt_test".into(),
            Self::DownloadSpeechModel(id) => format!("onboarding:speech_dl:{id}"),
            Self::CancelSpeechDownload => "onboarding:speech_cancel".into(),
            Self::UseSpeechModel(id) => format!("onboarding:speech_use:{id}"),
            Self::UseCloudSpeech => "onboarding:speech_cloud".into(),
            Self::ToggleVoiceOn => "onboarding:voice_on".into(),
            Self::SelectReplyVoiceEngine(e) => format!("onboarding:voice_engine:{e:?}"),
            Self::PlayTestReply => "onboarding:play_test".into(),
            Self::RunPracticeGuide => "onboarding:practice_guide".into(),
            Self::RunScreenDryRun => "onboarding:screen_dry_run".into(),
            Self::SelectMode(m) => format!("onboarding:mode:{m:?}"),
            Self::ToggleLaunchAtSignIn => "onboarding:launch_at_sign_in".into(),
            Self::ToggleMemoryEnabled => "onboarding:memory_enabled".into(),
            Self::Back => "onboarding:back".into(),
            Self::Skip => "onboarding:skip".into(),
            Self::Primary => "onboarding:primary".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessibilityEntry {
    pub label: String,
    pub hint: Option<String>,
    pub value: Option<String>,
    pub is_control: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct HitTarget {
    pub id: String,
    pub rect: Rect,
    pub action: OnboardingAction,
    pub label: String,
    pub hint: String,
    pub enabled: bool,
}

#[derive(Debug, Clone)]
pub struct OnboardingScene {
    pub width: u32,
    pub height: u32,
    pub theme: ThemeMode,
    pub targets: Vec<HitTarget>,
    pub accessibility: Vec<AccessibilityEntry>,
}

impl OnboardingScene {
    pub fn hit_test(&self, x: f32, y: f32) -> Option<OnboardingAction> {
        self.targets
            .iter()
            .rev()
            .find(|t| t.enabled && t.rect.contains(x, y))
            .map(|t| t.action.clone())
    }

    pub fn hit_id(&self, x: f32, y: f32) -> Option<&str> {
        self.targets
            .iter()
            .rev()
            .find(|t| t.enabled && t.rect.contains(x, y))
            .map(|t| t.id.as_str())
    }
}

impl OnboardingState {
    /// Dispatches an interactive UI action against this state controller.
    pub fn dispatch(&mut self, action: OnboardingAction) -> bool {
        match action {
            OnboardingAction::RunFirstLook => self.begin_first_look(),
            OnboardingAction::CheckAccountsAgain => {
                for cli in AgentCli::ALL {
                    self.agent_accounts.insert(cli, AgentAccountStatus::Checking);
                }
                true
            }
            OnboardingAction::UseAgentCli(cli) => {
                match cli.route() {
                    AgentRoute::Provider(name) => self.choose_model(name),
                    AgentRoute::Manual(name) => {
                        self.choose_model(name);
                        self.manual_open = Some(true);
                    }
                }
                true
            }
            OnboardingAction::StartChatGptSignIn => {
                if self.chatgpt_sign_in.can_sign_in() {
                    self.chatgpt_sign_in_flow = ChatGptSignInFlow::Waiting { page: None };
                    true
                } else {
                    false
                }
            }
            OnboardingAction::CancelChatGptSignIn => {
                self.chatgpt_sign_in_flow = ChatGptSignInFlow::Failed("Sign-in cancelled.".into());
                true
            }
            OnboardingAction::ToggleManualSection => {
                self.manual_open = Some(!self.show_manual());
                true
            }
            OnboardingAction::SelectProvider(p) => {
                self.choose_model(&p);
                true
            }
            OnboardingAction::FocusField(field) => self.focus_field(Some(field)),
            OnboardingAction::BeginReplaceKey => {
                self.key_draft.begin_replacement();
                self.key_check = KeyCheckPhase::Idle;
                self.focused_field = Some(OnboardingTextField::ApiKey);
                self.field_selected_all = false;
                true
            }
            OnboardingAction::CheckAndSaveKey => {
                if self.key_draft.can_save() && self.key_check != KeyCheckPhase::Checking {
                    self.key_check = KeyCheckPhase::Checking;
                    true
                } else {
                    false
                }
            }
            OnboardingAction::SaveKeyWithoutChecking => {
                self.save_key_without_checking();
                true
            }
            OnboardingAction::UseDemoModel => {
                self.choose_model("Demo");
                true
            }
            OnboardingAction::SelectCaptureScope(scope) => {
                self.capture_mode = scope;
                true
            }
            OnboardingAction::SelectPrivateApp(app) => {
                self.private_app = app;
                true
            }
            OnboardingAction::OpenPermissionSettings(idx) => {
                if let Some(info) = WINDOWS_PERMISSIONS.get(idx) {
                    self.last_settings_uri_opened = Some(info.settings_uri.to_string());
                    let _ = open_windows_settings(info.settings_uri);
                    true
                } else {
                    false
                }
            }
            OnboardingAction::ToggleShortcutRecorder => {
                if self.shortcut_recorder.recording {
                    self.shortcut_recorder.cancel();
                } else {
                    self.shortcut_recorder.begin();
                }
                true
            }
            OnboardingAction::RestoreDefaultShortcut => {
                self.talk_shortcut = ShortcutBinding::default_talk();
                self.shortcut_recorder.cancel();
                true
            }
            OnboardingAction::ToggleHoldToTalkTest => {
                self.ptt_testing = !self.ptt_testing;
                if !self.ptt_testing {
                    self.mic_test_dbfs = -90.0;
                }
                true
            }
            OnboardingAction::DownloadSpeechModel(id) => self.speech_install.begin(&id),
            OnboardingAction::CancelSpeechDownload => {
                self.speech_install.cancel();
                true
            }
            OnboardingAction::UseSpeechModel(id) => {
                if self.speech_install.state(&id) == SpeechModelState::Ready {
                    self.speech_model = id;
                    true
                } else {
                    false
                }
            }
            OnboardingAction::UseCloudSpeech => {
                self.speech_model.clear();
                true
            }
            OnboardingAction::ToggleVoiceOn => {
                self.voice_on = !self.voice_on;
                true
            }
            OnboardingAction::SelectReplyVoiceEngine(engine) => {
                self.voice_engine = engine;
                true
            }
            OnboardingAction::PlayTestReply => {
                self.test_replies_played += 1;
                true
            }
            OnboardingAction::RunPracticeGuide => {
                if self.guide_phase.running() {
                    false
                } else {
                    self.start_guide();
                    true
                }
            }
            OnboardingAction::RunScreenDryRun => {
                if !self.flow.may_send(self.facts()) || self.demo_state == DemoRunState::Running {
                    false
                } else {
                    self.request_dry_run(!self.has_key())
                }
            }
            OnboardingAction::SelectMode(mode) => {
                if self.first_look_active && self.mode != mode {
                    self.stop_first_look("Stopped: the mode changed.");
                }
                self.mode = mode;
                true
            }
            OnboardingAction::ToggleLaunchAtSignIn => {
                self.launch_at_sign_in = !self.launch_at_sign_in;
                true
            }
            OnboardingAction::ToggleMemoryEnabled => {
                self.memory_enabled = !self.memory_enabled;
                true
            }
            OnboardingAction::Back => self.press_back(),
            OnboardingAction::Skip => self.press_skip(),
            OnboardingAction::Primary => self.press_primary(),
        }
    }
}

// ============================================================================
// 9. Pure-Rust 2D SDF Antialiased Renderer, Proportional Font & PNG Encoder
// ============================================================================

struct Canvas {
    width: usize,
    height: usize,
    scale: f32,
    rgba: Vec<u8>,
}

impl Canvas {
    fn new_scaled(logical_width: u32, logical_height: u32, scale: f32, bg: [u8; 4]) -> Self {
        let scale = if scale.is_finite() { scale.clamp(1.0, 4.0) } else { 1.0 };
        let w = ((logical_width as f32) * scale).round().max(1.0) as usize;
        let h = ((logical_height as f32) * scale).round().max(1.0) as usize;
        let mut rgba = vec![0u8; w * h * 4];
        for px in rgba.chunks_exact_mut(4) {
            px.copy_from_slice(&bg);
        }
        Self {
            width: w,
            height: h,
            scale,
            rgba,
        }
    }

    #[inline]
    fn blend_pixel(&mut self, x: i32, y: i32, src: [u8; 4], coverage: f32) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return;
        }
        let a = (f32::from(src[3]) / 255.0) * coverage.clamp(0.0, 1.0);
        if a <= 0.001 {
            return;
        }
        let idx = (y as usize * self.width + x as usize) * 4;
        if a >= 0.999 {
            self.rgba[idx] = src[0];
            self.rgba[idx + 1] = src[1];
            self.rgba[idx + 2] = src[2];
            self.rgba[idx + 3] = 255;
            return;
        }
        let inv = 1.0 - a;
        self.rgba[idx] = (f32::from(src[0]) * a + f32::from(self.rgba[idx]) * inv + 0.5) as u8;
        self.rgba[idx + 1] = (f32::from(src[1]) * a + f32::from(self.rgba[idx + 1]) * inv + 0.5) as u8;
        self.rgba[idx + 2] = (f32::from(src[2]) * a + f32::from(self.rgba[idx + 2]) * inv + 0.5) as u8;
        self.rgba[idx + 3] = 255;
    }

    fn fill_rect(&mut self, r: Rect, color: [u8; 4]) {
        let s = self.scale;
        let r = Rect::new(r.x * s, r.y * s, r.w * s, r.h * s);
        let x0 = (r.x.floor() as i32).max(0);
        let y0 = (r.y.floor() as i32).max(0);
        let x1 = ((r.x + r.w).ceil() as i32).min(self.width as i32);
        let y1 = ((r.y + r.h).ceil() as i32).min(self.height as i32);
        for y in y0..y1 {
            for x in x0..x1 {
                self.blend_pixel(x, y, color, 1.0);
            }
        }
    }

    fn fill_vertical_gradient(&mut self, r: Rect, stops: [u32; 4]) {
        let s = self.scale;
        let r = Rect::new(r.x * s, r.y * s, r.w * s, r.h * s);
        let x0 = (r.x.floor() as i32).max(0);
        let y0 = (r.y.floor() as i32).max(0);
        let x1 = ((r.x + r.w).ceil() as i32).min(self.width as i32);
        let y1 = ((r.y + r.h).ceil() as i32).min(self.height as i32);
        let h = r.h.max(1.0);
        for y in y0..y1 {
            let t = ((y as f32 + 0.5 - r.y) / h).clamp(0.0, 1.0);
            let seg = t * 3.0;
            let idx = (seg.floor() as usize).min(2);
            let frac = seg - idx as f32;
            let c0 = hex_rgba(stops[idx], 255);
            let c1 = hex_rgba(stops[idx + 1], 255);
            let col = [
                (f32::from(c0[0]) + (f32::from(c1[0]) - f32::from(c0[0])) * frac + 0.5) as u8,
                (f32::from(c0[1]) + (f32::from(c1[1]) - f32::from(c0[1])) * frac + 0.5) as u8,
                (f32::from(c0[2]) + (f32::from(c1[2]) - f32::from(c0[2])) * frac + 0.5) as u8,
                255,
            ];
            for x in x0..x1 {
                self.blend_pixel(x, y, col, 1.0);
            }
        }
    }

    fn sd_rounded_box(px: f32, py: f32, r: Rect, radius: f32) -> f32 {
        let rad = radius.min(r.w * 0.5).min(r.h * 0.5).max(0.0);
        let cx = r.x + r.w * 0.5;
        let cy = r.y + r.h * 0.5;
        let qx = (px - cx).abs() - (r.w * 0.5 - rad);
        let qy = (py - cy).abs() - (r.h * 0.5 - rad);
        let out = qx.max(0.0).hypot(qy.max(0.0));
        let inside = qx.max(qy).min(0.0);
        out + inside - rad
    }

    fn fill_rounded_rect(&mut self, r: Rect, radius: f32, color: [u8; 4]) {
        if r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        let s = self.scale;
        let r = Rect::new(r.x * s, r.y * s, r.w * s, r.h * s);
        let radius = radius * s;
        let x0 = (r.x.floor() as i32 - 1).max(0);
        let y0 = (r.y.floor() as i32 - 1).max(0);
        let x1 = ((r.x + r.w).ceil() as i32 + 1).min(self.width as i32);
        let y1 = ((r.y + r.h).ceil() as i32 + 1).min(self.height as i32);
        for y in y0..y1 {
            for x in x0..x1 {
                let d = Self::sd_rounded_box(x as f32 + 0.5, y as f32 + 0.5, r, radius);
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend_pixel(x, y, color, cov);
                }
            }
        }
    }

    fn stroke_rounded_rect(&mut self, r: Rect, radius: f32, width: f32, color: [u8; 4]) {
        if r.w <= 0.0 || r.h <= 0.0 || width <= 0.0 {
            return;
        }
        let s = self.scale;
        let r = Rect::new(r.x * s, r.y * s, r.w * s, r.h * s);
        let radius = radius * s;
        let width = width * s;
        let pad = width.ceil() as i32 + 2;
        let x0 = (r.x.floor() as i32 - pad).max(0);
        let y0 = (r.y.floor() as i32 - pad).max(0);
        let x1 = ((r.x + r.w).ceil() as i32 + pad).min(self.width as i32);
        let y1 = ((r.y + r.h).ceil() as i32 + pad).min(self.height as i32);
        let half = width * 0.5;
        for y in y0..y1 {
            for x in x0..x1 {
                let d = Self::sd_rounded_box(x as f32 + 0.5, y as f32 + 0.5, r, radius).abs() - half;
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend_pixel(x, y, color, cov);
                }
            }
        }
    }

    fn fill_shadow(&mut self, r: Rect, radius: f32, dy: f32, spread: f32, alpha: u8) {
        let s = self.scale;
        let sr = Rect::new(r.x * s, (r.y + dy) * s, r.w * s, r.h * s);
        let radius = radius * s;
        let spread = spread * s;
        let pad = spread.ceil() as i32 + 2;
        let x0 = (sr.x.floor() as i32 - pad).max(0);
        let y0 = (sr.y.floor() as i32 - pad).max(0);
        let x1 = ((sr.x + sr.w).ceil() as i32 + pad).min(self.width as i32);
        let y1 = ((sr.y + sr.h).ceil() as i32 + pad).min(self.height as i32);
        let sp = spread.max(1.0);
        for y in y0..y1 {
            for x in x0..x1 {
                let d = Self::sd_rounded_box(x as f32 + 0.5, y as f32 + 0.5, sr, radius);
                if d < sp {
                    let t = (1.0 - (d.max(0.0) / sp)).powf(2.0);
                    self.blend_pixel(x, y, [0, 0, 0, alpha], t);
                }
            }
        }
    }

    fn fill_circle(&mut self, cx: f32, cy: f32, r: f32, color: [u8; 4]) {
        let s = self.scale;
        let cx = cx * s;
        let cy = cy * s;
        let r = r * s;
        let x0 = ((cx - r).floor() as i32 - 1).max(0);
        let y0 = ((cy - r).floor() as i32 - 1).max(0);
        let x1 = ((cx + r).ceil() as i32 + 1).min(self.width as i32);
        let y1 = ((cy + r).ceil() as i32 + 1).min(self.height as i32);
        for y in y0..y1 {
            for x in x0..x1 {
                let d = (x as f32 + 0.5 - cx).hypot(y as f32 + 0.5 - cy) - r;
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend_pixel(x, y, color, cov);
                }
            }
        }
    }

    fn stroke_circle(&mut self, cx: f32, cy: f32, r: f32, width: f32, color: [u8; 4]) {
        let s = self.scale;
        let cx = cx * s;
        let cy = cy * s;
        let r = r * s;
        let width = width * s;
        let pad = width.ceil() as i32 + 2;
        let x0 = ((cx - r).floor() as i32 - pad).max(0);
        let y0 = ((cy - r).floor() as i32 - pad).max(0);
        let x1 = ((cx + r).ceil() as i32 + pad).min(self.width as i32);
        let y1 = ((cy + r).ceil() as i32 + pad).min(self.height as i32);
        let half = width * 0.5;
        for y in y0..y1 {
            for x in x0..x1 {
                let d = ((x as f32 + 0.5 - cx).hypot(y as f32 + 0.5 - cy) - r).abs() - half;
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend_pixel(x, y, color, cov);
                }
            }
        }
    }

    fn draw_line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, width: f32, color: [u8; 4]) {
        let s = self.scale;
        let x0 = x0 * s;
        let y0 = y0 * s;
        let x1 = x1 * s;
        let y1 = y1 * s;
        let width = width * s;
        let pad = width.ceil() as i32 + 2;
        let min_x = (x0.min(x1).floor() as i32 - pad).max(0);
        let max_x = (x0.max(x1).ceil() as i32 + pad).min(self.width as i32);
        let min_y = (y0.min(y1).floor() as i32 - pad).max(0);
        let max_y = (y0.max(y1).ceil() as i32 + pad).min(self.height as i32);
        let dx = x1 - x0;
        let dy = y1 - y0;
        let len2 = dx * dx + dy * dy;
        let half = width * 0.5;
        for y in min_y..max_y {
            for x in min_x..max_x {
                let px = x as f32 + 0.5;
                let py = y as f32 + 0.5;
                let t = if len2 > 0.0001 {
                    (((px - x0) * dx + (py - y0) * dy) / len2).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let proj_x = x0 + t * dx;
                let proj_y = y0 + t * dy;
                let d = (px - proj_x).hypot(py - proj_y) - half;
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov > 0.0 {
                    self.blend_pixel(x, y, color, cov);
                }
            }
        }
    }

    fn draw_check(&mut self, cx: f32, cy: f32, size: f32, width: f32, color: [u8; 4]) {
        let r = size * 0.5;
        self.draw_line(cx - r * 0.65, cy + r * 0.05, cx - r * 0.15, cy + r * 0.55, width, color);
        self.draw_line(cx - r * 0.15, cy + r * 0.55, cx + r * 0.72, cy - r * 0.45, width, color);
    }

    /// Draws the exact Freefall Companion Drop teardrop (`tip=(3,3)`, circle `(16,16)` r=9).
    fn draw_buddy_drop(&mut self, origin_x: f32, origin_y: f32, drop_scale: f32, state: BuddyVisualState) {
        let ds = self.scale;
        let px_origin_x = origin_x * ds;
        let px_origin_y = origin_y * ds;
        let px_scale = drop_scale * ds;
        let size = 28.0 * px_scale;
        let pad = (6.0 * px_scale).ceil() as i32;
        let x0 = (px_origin_x.floor() as i32 - pad).max(0);
        let y0 = (px_origin_y.floor() as i32 - pad).max(0);
        let x1 = ((px_origin_x + size).ceil() as i32 + pad).min(self.width as i32);
        let y1 = ((px_origin_y + size).ceil() as i32 + pad).min(self.height as i32);

        let top = hex_rgba(ObPalette::CANOPY_HI, 255);
        let mid = hex_rgba(ObPalette::CANOPY, 255);
        let bot = hex_rgba(ObPalette::CANOPY_DEEP, 255);

        // Signed distance to teardrop union: circle (16,16,r=9) U triangle (3,3)-(18.43,7.34)-(7.34,18.43).
        fn sd_tri(px: f32, py: f32, a: (f32, f32), b: (f32, f32), c: (f32, f32)) -> f32 {
            let e0 = (b.0 - a.0, b.1 - a.1);
            let e1 = (c.0 - b.0, c.1 - b.1);
            let e2 = (a.0 - c.0, a.1 - c.1);
            let v0 = (px - a.0, py - a.1);
            let v1 = (px - b.0, py - b.1);
            let v2 = (px - c.0, py - c.1);
            let pq = |v: (f32, f32), e: (f32, f32)| {
                let t = ((v.0 * e.0 + v.1 * e.1) / (e.0 * e.0 + e.1 * e.1)).clamp(0.0, 1.0);
                (v.0 - e.0 * t, v.1 - e.1 * t)
            };
            let p0 = pq(v0, e0);
            let p1 = pq(v1, e1);
            let p2 = pq(v2, e2);
            let s = (e0.0 * e2.1 - e0.1 * e2.0).signum();
            let d0 = p0.0 * p0.0 + p0.1 * p0.1;
            let d1 = p1.0 * p1.0 + p1.1 * p1.1;
            let d2 = p2.0 * p2.0 + p2.1 * p2.1;
            let s0 = s * (v0.0 * e0.1 - v0.1 * e0.0);
            let s1 = s * (v1.0 * e1.1 - v1.1 * e1.0);
            let s2 = s * (v2.0 * e2.1 - v2.1 * e2.0);
            let dist = d0.min(d1).min(d2).sqrt();
            if s0.min(s1).min(s2) > 0.0 { -dist } else { dist }
        }

        let sd_drop = |ux: f32, uy: f32| -> f32 {
            let dc = (ux - 16.0).hypot(uy - 16.0) - 9.0;
            let dt = sd_tri(ux, uy, (3.0, 3.0), (18.43, 7.34), (7.34, 18.43));
            dc.min(dt)
        };

        // Soft glow beneath the Drop
        for y in y0..y1 {
            for x in x0..x1 {
                let ux = (x as f32 + 0.5 - px_origin_x) / px_scale;
                let uy = (y as f32 + 0.5 - px_origin_y - 3.5 * px_scale) / px_scale;
                let d = sd_drop(ux, uy);
                if d < 5.0 {
                    let t = (1.0 - d.max(0.0) / 5.0).powf(2.0);
                    self.blend_pixel(x, y, [mid[0], mid[1], mid[2], 95], t);
                }
            }
        }

        // Teardrop body + white border + diagonal specular highlight
        for y in y0..y1 {
            for x in x0..x1 {
                let ux = (x as f32 + 0.5 - px_origin_x) / px_scale;
                let uy = (y as f32 + 0.5 - px_origin_y) / px_scale;
                let d = sd_drop(ux, uy) * px_scale;
                let body_cov = (0.5 - d).clamp(0.0, 1.0);
                if body_cov > 0.0 {
                    let gt = ((ux + uy) / 50.0).clamp(0.0, 1.0);
                    let (a, b, f) = if gt < 0.5 {
                        (top, mid, gt * 2.0)
                    } else {
                        (mid, bot, (gt - 0.5) * 2.0)
                    };
                    let col = [
                        (f32::from(a[0]) + (f32::from(b[0]) - f32::from(a[0])) * f) as u8,
                        (f32::from(a[1]) + (f32::from(b[1]) - f32::from(a[1])) * f) as u8,
                        (f32::from(a[2]) + (f32::from(b[2]) - f32::from(a[2])) * f) as u8,
                        255,
                    ];
                    self.blend_pixel(x, y, col, body_cov);
                    // Specular highlight rotated -45 deg at (12.5, 12.5)
                    let rx = (ux - 12.5) * 0.707 - (uy - 12.5) * 0.707;
                    let ry = (ux - 12.5) * 0.707 + (uy - 12.5) * 0.707;
                    if (rx / 4.5).powi(2) + (ry / 3.0).powi(2) <= 1.0 {
                        self.blend_pixel(x, y, [255, 255, 255, 90], body_cov);
                    }
                }
                let border_d = d.abs() - 0.8 * px_scale;
                let border_cov = (0.5 - border_d).clamp(0.0, 1.0);
                if border_cov > 0.0 {
                    self.blend_pixel(x, y, [255, 255, 255, 242], border_cov);
                }
            }
        }

        // Logical coords below: stroke_circle, draw_check, and draw_line apply self.scale.
        let cx = origin_x + 16.0 * drop_scale;
        let cy = origin_y + 16.0 * drop_scale;
        match state {
            BuddyVisualState::Done => {
                self.stroke_circle(cx, cy, 12.0 * drop_scale, 1.8 * drop_scale, hex_rgba(0x1FA971, 140));
                self.draw_check(cx, cy, 8.0 * drop_scale, 2.0 * drop_scale, [255, 255, 255, 255]);
            }
            BuddyVisualState::Thinking => {
                // Subtle sky shimmer band inside thinking Drop
                self.draw_line(
                    cx - 4.0 * drop_scale,
                    cy - 5.0 * drop_scale,
                    cx + 4.0 * drop_scale,
                    cy + 5.0 * drop_scale,
                    3.0 * drop_scale,
                    [255, 255, 255, 130],
                );
            }
            BuddyVisualState::Working | BuddyVisualState::Idle => {}
        }
    }

    fn draw_text(&mut self, text: &str, x: f32, y: f32, scale: u32, bold: bool, color: [u8; 4]) -> f32 {
        let ds = self.scale;
        let s_u = scale.max(1);
        let s_f = s_u as f32;
        if (ds - 1.0).abs() < 1e-4 && text.is_ascii() {
            let mut pen_x = x.round() as i32;
            let base_y = y.round() as i32;
            let s = s_u as i32;
            let bold_extra = if bold { 1 } else { 0 };
            for ch in text.chars() {
                if ch == ' ' {
                    pen_x += 4 * s;
                    continue;
                }
                let (rows, min_col, width) = glyph_bitmap(ch);
                for (ry, &row) in rows.iter().enumerate() {
                    if row == 0 {
                        continue;
                    }
                    for col in min_col..(min_col + width) {
                        if (row & (1 << (6 - col))) != 0 {
                            let px = pen_x + (col - min_col) * s;
                            let py = base_y + ry as i32 * s;
                            for dy in 0..s {
                                for dx in 0..(s + bold_extra) {
                                    self.blend_pixel(px + dx, py + dy, color, 1.0);
                                }
                            }
                        }
                    }
                }
                pen_x += (width + 1) * s + bold_extra;
            }
            return (pen_x - x.round() as i32) as f32;
        }

        let px_scale = s_f * ds;
        let bold_extra_logical = if bold { 1.0 } else { 0.0 };
        let bold_extra_px = bold_extra_logical * ds;
        let base_y_px = y * ds;
        let mut pen_logical = x;
        for ch in text.chars() {
            if ch == ' ' {
                pen_logical += 4.0 * s_f;
                continue;
            }
            let wide = is_cjk_wide(ch);
            let adv = if wide {
                0.95 * (10.0 * s_f)
            } else {
                let (_, _, width) = glyph_bitmap(ch);
                (width + 1) as f32 * s_f + bold_extra_logical
            };
            #[cfg(windows)]
            if !ch.is_ascii()
                && let Some(glyph) =
                    crate::win::font::rasterize_glyph(ch, (10.0 * px_scale).round().max(8.0) as u32, bold, false)
            {
                let ox = (pen_logical * ds).round() as i32;
                let oy = base_y_px.round() as i32;
                let gw = glyph.width as i32;
                let gh = glyph.height as i32;
                for py in 0..gh {
                    let row = (py as usize) * (glyph.width as usize);
                    for px in 0..gw {
                        let cov = glyph.alpha[row + px as usize] as f32 / 255.0;
                        if cov > 0.004 {
                            self.blend_pixel(ox + px, oy + py, color, cov);
                        }
                    }
                }
                pen_logical += (glyph.advance_px / ds).max(adv * 0.5);
                continue;
            }
            let (rows, min_col, width) = glyph_bitmap(ch);
            let glyph_x_px = if wide {
                let box_w = width as f32 * px_scale;
                pen_logical * ds + ((adv * ds - box_w) * 0.5).max(0.0)
            } else {
                pen_logical * ds
            };
            for (ry, &row) in rows.iter().enumerate() {
                if row == 0 {
                    continue;
                }
                let py0 = (base_y_px + ry as f32 * px_scale).round() as i32;
                let py1 = (base_y_px + (ry + 1) as f32 * px_scale).round().max((py0 + 1) as f32) as i32;
                for col in min_col..(min_col + width) {
                    if (row & (1 << (6 - col))) != 0 {
                        let px0 = (glyph_x_px + (col - min_col) as f32 * px_scale).round() as i32;
                        let px1 = (glyph_x_px + (col - min_col + 1) as f32 * px_scale + bold_extra_px)
                            .round()
                            .max((px0 + 1) as f32) as i32;
                        for py in py0..py1 {
                            for px in px0..px1 {
                                self.blend_pixel(px, py, color, 1.0);
                            }
                        }
                    }
                }
            }
            pen_logical += adv;
        }
        (pen_logical - x).max(0.0)
    }

    fn draw_text_wrapped(&mut self, text: &str, x: f32, y: f32, max_w: f32, style: TextStyle) -> f32 {
        let lines = wrap_text(text, max_w, style.scale, style.bold);
        let mut cur_y = y;
        for line in &lines {
            self.draw_text(line, x, cur_y, style.scale, style.bold, style.color);
            cur_y += style.line_h;
        }
        lines.len() as f32 * style.line_h
    }
}

/// Measures single-line width in logical pixels using the exact glyph metrics.

#[derive(Clone, Copy)]
struct TextStyle {
    scale: u32,
    bold: bool,
    line_h: f32,
    color: [u8; 4],
}

impl TextStyle {
    const fn new(scale: u32, bold: bool, line_h: f32, color: [u8; 4]) -> Self {
        Self {
            scale,
            bold,
            line_h,
            color,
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

/// Closing punctuation that should not begin a new wrapped line (CJK kinsoku).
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

pub fn measure_text(text: &str, scale: u32, bold: bool) -> f32 {
    let s = scale.max(1) as f32;
    let bold_extra = if bold { 1.0 } else { 0.0 };
    let mut pen_x = 0.0_f32;
    for ch in text.chars() {
        if ch == ' ' {
            pen_x += 4.0 * s;
        } else if is_cjk_wide(ch) {
            pen_x += 0.95 * (10.0 * s);
        } else {
            let (_, _, width) = glyph_bitmap(ch);
            pen_x += (width + 1) as f32 * s + bold_extra;
        }
    }
    pen_x.max(0.0)
}

/// Word-wraps `text` cleanly (including CJK character boundaries) so no line exceeds `max_w`.
pub fn wrap_text(text: &str, max_w: f32, scale: u32, bold: bool) -> Vec<String> {
    let mut lines = Vec::new();
    for para in text.split('\n') {
        let mut current = String::new();
        for word in para.split_whitespace() {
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
                if measure_text(&candidate, scale, bold) <= max_w
                    || current.is_empty()
                    || unit.chars().next().is_some_and(is_cjk_closing_punct)
                {
                    current = candidate;
                } else {
                    lines.push(current);
                    current = unit;
                }
            }
        }
        if !current.is_empty() || lines.is_empty() {
            lines.push(current);
        }
    }
    lines
}

/// Proportional 7x10 bitmap glyph table (cap rows 1..8, descender rows 8..10).
/// Returns `(rows, min_col, tight_width)`.
fn glyph_bitmap(ch: char) -> ([u8; 10], i32, i32) {
    let rows: [u8; 10] = match ch {
        'A' => [0, 0x1C, 0x22, 0x41, 0x41, 0x7F, 0x41, 0x41, 0, 0],
        'B' => [0, 0x7E, 0x41, 0x41, 0x7E, 0x41, 0x41, 0x7E, 0, 0],
        'C' => [0, 0x3E, 0x41, 0x40, 0x40, 0x40, 0x41, 0x3E, 0, 0],
        'D' => [0, 0x7C, 0x42, 0x41, 0x41, 0x41, 0x42, 0x7C, 0, 0],
        'E' => [0, 0x7E, 0x40, 0x40, 0x7C, 0x40, 0x40, 0x7E, 0, 0],
        'F' => [0, 0x7E, 0x40, 0x40, 0x7C, 0x40, 0x40, 0x40, 0, 0],
        'G' => [0, 0x3E, 0x41, 0x40, 0x47, 0x41, 0x41, 0x3E, 0, 0],
        'H' => [0, 0x41, 0x41, 0x41, 0x7F, 0x41, 0x41, 0x41, 0, 0],
        'I' => [0, 0x38, 0x10, 0x10, 0x10, 0x10, 0x10, 0x38, 0, 0],
        'J' => [0, 0x1E, 0x04, 0x04, 0x04, 0x44, 0x44, 0x38, 0, 0],
        'K' => [0, 0x42, 0x44, 0x48, 0x70, 0x48, 0x44, 0x42, 0, 0],
        'L' => [0, 0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x7E, 0, 0],
        'M' => [0, 0x41, 0x63, 0x55, 0x49, 0x41, 0x41, 0x41, 0, 0],
        'N' => [0, 0x41, 0x61, 0x51, 0x49, 0x45, 0x43, 0x41, 0, 0],
        'O' => [0, 0x3E, 0x41, 0x41, 0x41, 0x41, 0x41, 0x3E, 0, 0],
        'P' => [0, 0x7E, 0x41, 0x41, 0x7E, 0x40, 0x40, 0x40, 0, 0],
        'Q' => [0, 0x3E, 0x41, 0x41, 0x41, 0x49, 0x46, 0x3D, 0, 0],
        'R' => [0, 0x7E, 0x41, 0x41, 0x7E, 0x48, 0x44, 0x42, 0, 0],
        'S' => [0, 0x3E, 0x41, 0x40, 0x3E, 0x01, 0x41, 0x3E, 0, 0],
        'T' => [0, 0x7F, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0, 0],
        'U' => [0, 0x41, 0x41, 0x41, 0x41, 0x41, 0x41, 0x3E, 0, 0],
        'V' => [0, 0x41, 0x41, 0x41, 0x22, 0x22, 0x14, 0x08, 0, 0],
        'W' => [0, 0x41, 0x41, 0x41, 0x49, 0x55, 0x63, 0x41, 0, 0],
        'X' => [0, 0x41, 0x22, 0x14, 0x08, 0x14, 0x22, 0x41, 0, 0],
        'Y' => [0, 0x41, 0x22, 0x14, 0x08, 0x08, 0x08, 0x08, 0, 0],
        'Z' => [0, 0x7F, 0x02, 0x04, 0x08, 0x10, 0x20, 0x7F, 0, 0],
        'a' => [0, 0, 0, 0x3C, 0x02, 0x3E, 0x42, 0x3F, 0, 0],
        'b' => [0, 0x40, 0x40, 0x7C, 0x42, 0x42, 0x42, 0x7C, 0, 0],
        'c' => [0, 0, 0, 0x3C, 0x42, 0x40, 0x42, 0x3C, 0, 0],
        'd' => [0, 0x02, 0x02, 0x3E, 0x42, 0x42, 0x42, 0x3E, 0, 0],
        'e' => [0, 0, 0, 0x3C, 0x42, 0x7E, 0x40, 0x3C, 0, 0],
        'f' => [0, 0x1C, 0x20, 0x78, 0x20, 0x20, 0x20, 0x20, 0, 0],
        'g' => [0, 0, 0, 0x3E, 0x42, 0x42, 0x3E, 0x02, 0x42, 0x3C],
        'h' => [0, 0x40, 0x40, 0x7C, 0x42, 0x42, 0x42, 0x42, 0, 0],
        'i' => [0, 0x10, 0, 0x30, 0x10, 0x10, 0x10, 0x38, 0, 0],
        'j' => [0, 0x08, 0, 0x18, 0x08, 0x08, 0x08, 0x08, 0x48, 0x30],
        'k' => [0, 0x40, 0x40, 0x44, 0x48, 0x70, 0x48, 0x44, 0, 0],
        'l' => [0, 0x30, 0x10, 0x10, 0x10, 0x10, 0x10, 0x38, 0, 0],
        'm' => [0, 0, 0, 0x76, 0x49, 0x49, 0x49, 0x49, 0, 0],
        'n' => [0, 0, 0, 0x7C, 0x42, 0x42, 0x42, 0x42, 0, 0],
        'o' => [0, 0, 0, 0x3C, 0x42, 0x42, 0x42, 0x3C, 0, 0],
        'p' => [0, 0, 0, 0x7C, 0x42, 0x42, 0x7C, 0x40, 0x40, 0x40],
        'q' => [0, 0, 0, 0x3E, 0x42, 0x42, 0x3E, 0x02, 0x02, 0x02],
        'r' => [0, 0, 0, 0x5C, 0x62, 0x40, 0x40, 0x40, 0, 0],
        's' => [0, 0, 0, 0x3E, 0x40, 0x3C, 0x02, 0x7C, 0, 0],
        't' => [0, 0x20, 0x20, 0x78, 0x20, 0x20, 0x22, 0x1C, 0, 0],
        'u' => [0, 0, 0, 0x42, 0x42, 0x42, 0x42, 0x3E, 0, 0],
        'v' => [0, 0, 0, 0x42, 0x42, 0x24, 0x24, 0x18, 0, 0],
        'w' => [0, 0, 0, 0x49, 0x49, 0x49, 0x49, 0x36, 0, 0],
        'x' => [0, 0, 0, 0x42, 0x24, 0x18, 0x24, 0x42, 0, 0],
        'y' => [0, 0, 0, 0x42, 0x42, 0x42, 0x3E, 0x02, 0x42, 0x3C],
        'z' => [0, 0, 0, 0x7E, 0x04, 0x18, 0x20, 0x7E, 0, 0],
        '0' => [0, 0x3C, 0x46, 0x4A, 0x52, 0x62, 0x42, 0x3C, 0, 0],
        '1' => [0, 0x18, 0x38, 0x18, 0x18, 0x18, 0x18, 0x7E, 0, 0],
        '2' => [0, 0x3C, 0x42, 0x02, 0x1C, 0x20, 0x40, 0x7E, 0, 0],
        '3' => [0, 0x3C, 0x42, 0x02, 0x1C, 0x02, 0x42, 0x3C, 0, 0],
        '4' => [0, 0x08, 0x18, 0x28, 0x48, 0x7E, 0x08, 0x08, 0, 0],
        '5' => [0, 0x7E, 0x40, 0x7C, 0x02, 0x02, 0x42, 0x3C, 0, 0],
        '6' => [0, 0x3C, 0x40, 0x7C, 0x42, 0x42, 0x42, 0x3C, 0, 0],
        '7' => [0, 0x7E, 0x02, 0x04, 0x08, 0x10, 0x10, 0x10, 0, 0],
        '8' => [0, 0x3C, 0x42, 0x42, 0x3C, 0x42, 0x42, 0x3C, 0, 0],
        '9' => [0, 0x3C, 0x42, 0x42, 0x3E, 0x02, 0x02, 0x3C, 0, 0],
        '.' => [0, 0, 0, 0, 0, 0, 0x18, 0x18, 0, 0],
        ',' => [0, 0, 0, 0, 0, 0, 0x18, 0x18, 0x10, 0x20],
        ':' => [0, 0, 0, 0x18, 0x18, 0, 0x18, 0x18, 0, 0],
        ';' => [0, 0, 0, 0x18, 0x18, 0, 0x18, 0x18, 0x10, 0x20],
        '!' => [0, 0x18, 0x18, 0x18, 0x18, 0x18, 0, 0x18, 0, 0],
        '?' => [0, 0x3C, 0x42, 0x04, 0x08, 0x08, 0, 0x08, 0, 0],
        '-' | '\u{2013}' | '\u{2014}' => [0, 0, 0, 0, 0x3C, 0, 0, 0, 0, 0],
        '_' => [0, 0, 0, 0, 0, 0, 0, 0, 0x7E, 0],
        '+' => [0, 0, 0x08, 0x08, 0x3E, 0x08, 0x08, 0, 0, 0],
        '=' => [0, 0, 0, 0x3E, 0, 0x3E, 0, 0, 0, 0],
        '/' => [0, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0, 0, 0],
        '\\' => [0, 0x40, 0x20, 0x10, 0x08, 0x04, 0x02, 0, 0, 0],
        '(' => [0, 0x0C, 0x10, 0x20, 0x20, 0x20, 0x10, 0x0C, 0, 0],
        ')' => [0, 0x30, 0x08, 0x04, 0x04, 0x04, 0x08, 0x30, 0, 0],
        '[' => [0, 0x38, 0x20, 0x20, 0x20, 0x20, 0x20, 0x38, 0, 0],
        ']' => [0, 0x38, 0x08, 0x08, 0x08, 0x08, 0x08, 0x38, 0, 0],
        '<' => [0, 0x04, 0x08, 0x10, 0x20, 0x10, 0x08, 0x04, 0, 0],
        '>' => [0, 0x20, 0x10, 0x08, 0x04, 0x08, 0x10, 0x20, 0, 0],
        '&' => [0, 0x38, 0x44, 0x38, 0x4A, 0x44, 0x42, 0x3D, 0, 0],
        '%' => [0, 0x62, 0x64, 0x08, 0x10, 0x26, 0x46, 0, 0, 0],
        '$' => [0, 0x08, 0x3E, 0x48, 0x3C, 0x0A, 0x7C, 0x08, 0, 0],
        '@' => [0, 0x3C, 0x42, 0x4E, 0x52, 0x4E, 0x40, 0x3C, 0, 0],
        '#' => [0, 0x24, 0x7E, 0x24, 0x24, 0x7E, 0x24, 0, 0, 0],
        '*' => [0, 0, 0x24, 0x18, 0x7E, 0x18, 0x24, 0, 0, 0],
        '~' => [0, 0, 0, 0x26, 0x59, 0, 0, 0, 0, 0],
        '|' => [0, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0, 0],
        '\'' | '\u{2018}' | '\u{2019}' => [0, 0x10, 0x10, 0x20, 0, 0, 0, 0, 0, 0],
        '"' | '\u{201C}' | '\u{201D}' => [0, 0x24, 0x24, 0x48, 0, 0, 0, 0, 0, 0],
        '\u{00B7}' => [0, 0, 0, 0, 0x18, 0x18, 0, 0, 0, 0],
        '\u{2192}' => [0, 0, 0x04, 0x02, 0x7F, 0x02, 0x04, 0, 0, 0],
        '\u{2713}' => [0, 0, 0x02, 0x04, 0x48, 0x30, 0x10, 0, 0, 0],
        '\u{2026}' => [0, 0, 0, 0, 0, 0, 0x55, 0, 0, 0],
        _ => [0, 0x3E, 0x22, 0x22, 0x22, 0x22, 0x22, 0x3E, 0, 0],
    };
    let mut min_col = 7i32;
    let mut max_col = -1i32;
    for &row in &rows {
        for col in 0..7 {
            if (row & (1 << (6 - col))) != 0 {
                min_col = min_col.min(col);
                max_col = max_col.max(col);
            }
        }
    }
    if max_col < min_col {
        (rows, 0, 3)
    } else {
        (rows, min_col, (max_col - min_col + 1).max(2))
    }
}

/// Builds both the interactive `OnboardingScene` (hit targets + accessibility log)
/// and optionally paints the exact `720x700` RGBA frame in a single shared layout pass!
pub fn layout_onboarding(state: &OnboardingState, theme: ThemeMode) -> OnboardingScene {
    let (scene, _) = build_and_render(state, theme, false, 1.0);
    scene
}

/// Renders the current onboarding state to a `720x700` RGBA pixel buffer.
pub fn render_onboarding_rgba(state: &OnboardingState, theme: ThemeMode) -> Vec<u8> {
    render_onboarding_rgba_scaled(state, theme, 1.0).2
}

/// Renders the current onboarding state to a HiDPI RGBA buffer at `scale` (clamped `1.0..=4.0`),
/// returning `(physical_width, physical_height, rgba_bytes)` while keeping `layout_onboarding` in
/// logical `720x700` DIPs.
pub fn render_onboarding_rgba_scaled(state: &OnboardingState, theme: ThemeMode, scale: f32) -> (u32, u32, Vec<u8>) {
    let scale = if scale.is_finite() { scale.clamp(1.0, 4.0) } else { 1.0 };
    let (_, canvas) = build_and_render(state, theme, true, scale);
    let c = canvas.expect("canvas produced when paint=true");
    (c.width as u32, c.height as u32, c.rgba)
}

/// Renders the current onboarding state to standard PNG bytes (`720x700` RGBA).
pub fn render_onboarding_png(state: &OnboardingState, theme: ThemeMode) -> Vec<u8> {
    let rgba = render_onboarding_rgba(state, theme);
    encode_png_rgba(WINDOW_WIDTH, WINDOW_HEIGHT, &rgba)
}

struct SceneCollector {
    targets: Vec<HitTarget>,
    accessibility: Vec<AccessibilityEntry>,
}

impl SceneCollector {
    fn new() -> Self {
        Self {
            targets: Vec::new(),
            accessibility: Vec::new(),
        }
    }

    fn push_label(&mut self, label: String) {
        self.accessibility.push(AccessibilityEntry {
            label,
            hint: None,
            value: None,
            is_control: false,
        });
    }

    fn push_control(
        &mut self,
        rect: Rect,
        action: OnboardingAction,
        label: String,
        hint: String,
        value: Option<String>,
        enabled: bool,
    ) {
        self.accessibility.push(AccessibilityEntry {
            label: label.clone(),
            hint: Some(hint.clone()),
            value,
            is_control: true,
        });
        self.targets.push(HitTarget {
            id: action.control_id(),
            rect,
            action,
            label,
            hint,
            enabled,
        });
    }
}

#[allow(clippy::too_many_lines)]
fn build_and_render(
    state: &OnboardingState,
    theme: ThemeMode,
    paint: bool,
    scale: f32,
) -> (OnboardingScene, Option<Canvas>) {
    let w = WINDOW_WIDTH as f32;
    let h = WINDOW_HEIGHT as f32;
    let mut canvas =
        paint.then(|| Canvas::new_scaled(WINDOW_WIDTH, WINDOW_HEIGHT, scale, ObPalette::SURFACE.rgba(theme)));
    let mut collector = SceneCollector::new();

    let ink = ObPalette::INK.rgba(theme);
    let ink2 = ObPalette::INK2.rgba(theme);
    let surface = ObPalette::SURFACE.rgba(theme);
    let card = ObPalette::CARD.rgba(theme);
    let card_on = ObPalette::CARD_ON.rgba(theme);
    let action_col = ObPalette::ACTION.rgba(theme);
    let action_txt = ObPalette::ACTION_TEXT.rgba(theme);
    let accent_txt = ObPalette::ACCENT_TEXT.rgba(theme);
    let ok_col = ObPalette::OK.rgba(theme);
    let line_col = ObPalette::LINE.rgba(theme);

    // --- Top bar (padding horizontal 28, top 22, bottom 12 -> total height ~66) ---
    if let Some(c) = &mut canvas {
        c.draw_text("Freefall", 28.0, 26.0, 2, true, ink);
    }
    let progress = state.flow.progress_label();
    collector.push_label(progress);

    // Three tab pills in capsule on top right
    let pill_specs: Vec<(OnboardingTab, String, f32)> = OnboardingTab::ALL
        .into_iter()
        .map(|tab| {
            let current = state.flow.step().tab() == Some(tab);
            let done = state.flow.step().tab().is_none_or(|cur| tab < cur);
            let text = if done && !current {
                format!("\u{2713} {}", tab.name())
            } else {
                format!("{} {}", tab.number(), tab.name())
            };
            let pw = measure_text(&text, 1, current) + 24.0;
            (tab, text, pw)
        })
        .collect();
    let total_pills_w: f32 = pill_specs.iter().map(|(_, _, pw)| *pw).sum::<f32>() + 10.0;
    let capsule_rect = Rect::new(w - 28.0 - total_pills_w, 20.0, total_pills_w, 34.0);
    if let Some(c) = &mut canvas {
        c.fill_rounded_rect(capsule_rect, 17.0, card);
        c.stroke_rounded_rect(capsule_rect, 17.0, 1.0, line_col);
        let mut px = capsule_rect.x + 3.0;
        for (tab, text, pw) in &pill_specs {
            let current = state.flow.step().tab() == Some(*tab);
            let pr = Rect::new(px, capsule_rect.y + 3.0, *pw, 28.0);
            if current {
                c.fill_rounded_rect(pr, 14.0, action_col);
            }
            let tw = measure_text(text, 1, current);
            c.draw_text(
                text,
                pr.x + (pr.w - tw) * 0.5,
                pr.y + 9.0,
                1,
                current,
                if current { action_txt } else { ink2 },
            );
            px += *pw + 2.0;
        }
    }

    let mut y = 66.0f32;

    // --- Hero sky art band ---
    let hero_h = state.flow.step().hero_height() as f32;
    if hero_h > 0.0 {
        let hero_rect = Rect::new(0.0, y, w, hero_h);
        if let Some(c) = &mut canvas {
            c.fill_vertical_gradient(hero_rect, ObPalette::sky(theme));
            match state.flow.step() {
                OnboardingStep::Share => draw_share_art(
                    c,
                    hero_rect,
                    &state.shown_recipients(),
                    (state.capture_mode == CaptureScopeChoice::PrivateApp)
                        .then(|| state.shared_app().unwrap_or("One app")),
                ),
                OnboardingStep::Permissions => draw_permissions_art(c, hero_rect, state.grants()),
                OnboardingStep::Practice => draw_practice_stage(c, hero_rect, state),
                OnboardingStep::Agent | OnboardingStep::Voice => {}
            }
        }
        y += hero_h;
    }

    // --- Content area header ---
    let left = 40.0f32;
    let content_w = w - 80.0;
    y += 14.0;
    let (title, subtitle) = state.page_copy();
    collector.push_label(title.into());
    if let Some(c) = &mut canvas {
        c.draw_text(title, left, y, 2, true, ink);
    }
    y += 26.0;
    let sub_h = if let Some(c) = &mut canvas {
        c.draw_text_wrapped(subtitle, left, y, content_w, TextStyle::new(1, false, 15.0, ink2))
    } else {
        wrap_text(subtitle, content_w, 1, false).len() as f32 * 15.0
    };
    y += sub_h + 14.0;

    // Footer boundary reserved at bottom (66px tall: divider at 634, buttons inside 648..686).
    let footer_top = h - 66.0;

    // --- Step Body ---
    match state.flow.step() {
        OnboardingStep::Agent => {
            // 1. First look ("See it work first")
            if state.first_look_available() || state.first_look_state != DemoRunState::Idle {
                let btn_label = if state.first_look_state == DemoRunState::Idle {
                    format!("See it work first: try \u{201C}{INSTANT_DEMO_TEXT}\u{201D}")
                } else {
                    format!("Try \u{201C}{INSTANT_DEMO_TEXT}\u{201D} again")
                };
                let bw = measure_text(&btn_label, 1, true) + 12.0;
                let br = Rect::new(left, y, bw, 24.0);
                let enabled = !state.first_look_active && state.first_look_available();
                if let Some(c) = &mut canvas {
                    c.draw_text(&btn_label, br.x, br.y + 6.0, 1, true, accent_txt);
                }
                collector.push_control(
                    br,
                    OnboardingAction::RunFirstLook,
                    format!("See it work first: try {INSTANT_DEMO_TEXT}"),
                    FIRST_LOOK_HINT.into(),
                    None,
                    enabled,
                );
                if let Some(line) = state.first_look_line() {
                    collector.push_label(line.clone());
                    if let Some(c) = &mut canvas {
                        let mut tx = br.x + bw + 10.0;
                        if state.first_look_active {
                            let pulse = 0.5 + 0.5 * (state.first_look_progress * std::f32::consts::TAU).sin();
                            let mut dot = action_col;
                            dot[3] = (120.0 + 135.0 * pulse).round() as u8;
                            c.fill_circle(tx + 4.0, y + 11.0, 3.5 + 1.0 * pulse, dot);
                            tx += 14.0;
                        }
                        c.draw_text_wrapped(
                            &line,
                            tx,
                            y + 6.0,
                            (content_w - (tx - left)).max(150.0),
                            TextStyle::new(1, false, 14.0, ink2),
                        );
                    }
                }
                y += 30.0;
            }

            // 2. Signed in on this PC
            collector.push_label("Signed in on this PC".into());
            let check_w = measure_text("Check again", 1, true) + 12.0;
            let check_rect = Rect::new(left + content_w - check_w, y - 4.0, check_w, 24.0);
            let check_enabled = !(state.checking_accounts() && !state.agent_accounts.is_empty());
            if let Some(c) = &mut canvas {
                c.draw_text("Signed in on this PC", left, y, 1, true, ink);
                c.draw_text(
                    "Check again",
                    check_rect.x + 4.0,
                    check_rect.y + 6.0,
                    1,
                    true,
                    accent_txt,
                );
            }
            collector.push_control(
                check_rect,
                OnboardingAction::CheckAccountsAgain,
                "Check again".into(),
                "Asks the Codex, Claude and Antigravity command line tools again whether they are signed in".into(),
                None,
                check_enabled,
            );
            y += 22.0;

            let signed = state.signed_in_clis();
            if state.checking_accounts() {
                let msg = "Looking for agents signed in on this PC";
                collector.push_label(msg.into());
                if let Some(c) = &mut canvas {
                    c.fill_rounded_rect(Rect::new(left, y, content_w, 34.0), 10.0, card);
                    c.stroke_rounded_rect(Rect::new(left, y, content_w, 34.0), 10.0, 1.0, line_col);
                    c.draw_text(msg, left + 14.0, y + 12.0, 1, false, ink2);
                }
                y += 42.0;
            } else if signed.is_empty() {
                let msg = "No signed-in agent found on this PC. Set one up below.";
                collector.push_label(msg.into());
                if let Some(c) = &mut canvas {
                    c.draw_text(msg, left, y + 2.0, 1, false, ink2);
                }
                y += 22.0;
            } else {
                let row_h = 62.0f32;
                let box_h = signed.len() as f32 * row_h;
                let box_rect = Rect::new(left, y, content_w, box_h);
                if let Some(c) = &mut canvas {
                    c.fill_rounded_rect(box_rect, 14.0, card);
                    c.stroke_rounded_rect(box_rect, 14.0, 1.0, line_col);
                }
                for (idx, cli) in signed.iter().enumerate() {
                    let ry = y + idx as f32 * row_h;
                    let selected = match cli.route() {
                        AgentRoute::Provider(name) => state.provider == name,
                        AgentRoute::Manual(_) => false,
                    };
                    let right_reserve = if selected {
                        measure_text("\u{2713} Selected", 1, true) + 28.0
                    } else {
                        measure_text(cli.button_title(), 1, true) + 48.0
                    };
                    let text_max_w = (content_w - 58.0 - right_reserve).max(200.0);
                    if let Some(c) = &mut canvas {
                        if idx > 0 {
                            c.fill_rect(Rect::new(left + 58.0, ry, content_w - 58.0, 1.0), line_col);
                        }
                        let icon_r = Rect::new(left + 12.0, ry + 14.0, 34.0, 34.0);
                        c.fill_rounded_rect(icon_r, 9.0, if selected { action_col } else { surface });
                        let glyph = match cli {
                            AgentCli::Codex => "C",
                            AgentCli::Claude => "*",
                            AgentCli::Antigravity => "A",
                        };
                        let gw = measure_text(glyph, 1, true);
                        c.draw_text(
                            glyph,
                            icon_r.x + (icon_r.w - gw) * 0.5,
                            icon_r.y + 12.0,
                            1,
                            true,
                            if selected { action_txt } else { ink },
                        );
                        c.draw_text(cli.account_name(), left + 58.0, ry + 9.0, 1, true, ink);
                        let nw = measure_text(cli.account_name(), 1, true);
                        c.draw_text("Signed in on this PC", left + 66.0 + nw, ry + 9.0, 1, false, ink2);
                        let line_h = c.draw_text_wrapped(
                            cli.card_line(),
                            left + 58.0,
                            ry + 24.0,
                            text_max_w,
                            TextStyle::new(1, false, 13.0, ink2),
                        );
                        if let AgentRoute::Provider(name) = cli.route() {
                            c.draw_text(&state.data_line(name), left + 58.0, ry + 26.0 + line_h, 1, true, ink);
                        }
                    }
                    if selected {
                        let tag = "\u{2713} Selected";
                        collector.push_label(format!("{}: selected", cli.account_name()));
                        if let Some(c) = &mut canvas {
                            let tw = measure_text(tag, 1, true);
                            c.draw_text(tag, left + content_w - 14.0 - tw, ry + 25.0, 1, true, accent_txt);
                        }
                    } else {
                        let bw = measure_text(cli.button_title(), 1, true) + 28.0;
                        let br = Rect::new(left + content_w - 12.0 - bw, ry + 14.0, bw, 34.0);
                        if let Some(c) = &mut canvas {
                            draw_secondary_button(c, br, cli.button_title(), theme, true);
                        }
                        collector.push_control(
                            br,
                            OnboardingAction::UseAgentCli(*cli),
                            cli.button_title().into(),
                            cli.card_line().into(),
                            None,
                            true,
                        );
                    }
                }
                y += box_h + 8.0;
            }

            // Codex installed but signed out -> "Sign in with ChatGPT"
            let codex_needs_signin = matches!(
                state.agent_accounts.get(&AgentCli::Codex),
                Some(AgentAccountStatus::SignedOut | AgentAccountStatus::ApiKeyOnly)
            ) || state.chatgpt_sign_in_flow != ChatGptSignInFlow::Idle;
            if !state.checking_accounts() && codex_needs_signin {
                let prompt = "Codex is on this PC but not signed in with ChatGPT. Sign in to use your ChatGPT plan, with no API key.";
                if let Some(c) = &mut canvas {
                    y += c.draw_text_wrapped(prompt, left, y, content_w, TextStyle::new(1, false, 14.0, ink2)) + 4.0;
                } else {
                    y += 18.0;
                }
                match &state.chatgpt_sign_in_flow {
                    ChatGptSignInFlow::Idle if state.chatgpt_sign_in.can_sign_in() => {
                        let br = Rect::new(left, y, 168.0, 32.0);
                        if let Some(c) = &mut canvas {
                            draw_secondary_button(c, br, "Sign in with ChatGPT", theme, true);
                        }
                        collector.push_control(
                            br,
                            OnboardingAction::StartChatGptSignIn,
                            "Sign in with ChatGPT".into(),
                            "Runs codex login for you, then switches Freefall to your ChatGPT plan.".into(),
                            None,
                            true,
                        );
                        y += 38.0;
                    }
                    ChatGptSignInFlow::Waiting { .. } => {
                        if let Some(c) = &mut canvas {
                            c.draw_text(
                                "Finish signing in on the page Codex opened in your browser.",
                                left,
                                y + 6.0,
                                1,
                                false,
                                ink2,
                            );
                        }
                        let cancel_r = Rect::new(left + content_w - 76.0, y, 76.0, 28.0);
                        if let Some(c) = &mut canvas {
                            draw_secondary_button(c, cancel_r, "Cancel", theme, true);
                        }
                        collector.push_control(
                            cancel_r,
                            OnboardingAction::CancelChatGptSignIn,
                            "Cancel sign-in".into(),
                            "Cancels Codex ChatGPT sign-in.".into(),
                            None,
                            true,
                        );
                        y += 34.0;
                    }
                    ChatGptSignInFlow::Failed(why) => {
                        if let Some(c) = &mut canvas {
                            c.draw_text(why, left, y + 4.0, 1, true, ink);
                        }
                        y += 20.0;
                    }
                    ChatGptSignInFlow::Idle => {}
                }
            }

            if let Some(c) = &mut canvas {
                c.draw_text(
                    "Freefall only asks each tool whether it is signed in. It never opens their sign-in files.",
                    left,
                    y,
                    1,
                    false,
                    ink2,
                );
            }
            y += 22.0;

            // 3. Configure manually disclosure group
            let manual_open = state.show_manual();
            let toggle_txt = if manual_open {
                "v Configure manually"
            } else {
                "> Configure manually"
            };
            let toggle_r = Rect::new(left, y, 180.0, 24.0);
            if let Some(c) = &mut canvas {
                c.draw_text(toggle_txt, toggle_r.x, toggle_r.y + 6.0, 1, true, ink2);
            }
            collector.push_control(
                toggle_r,
                OnboardingAction::ToggleManualSection,
                "Configure manually".into(),
                "An API key, kept in Windows Credential Manager, or a model running on this PC".into(),
                Some(if manual_open { "Open" } else { "Closed" }.into()),
                true,
            );
            y += 28.0;

            if manual_open {
                let is_manual_provider = MANUAL_PROVIDERS.iter().any(|(v, _)| *v == state.provider);
                let has_verdict = matches!(state.key_check, KeyCheckPhase::Done(_));
                let hint_lines = if is_manual_provider && state.provider != "Local" {
                    let chosen = state.chosen_provider();
                    if let Some(account) = chosen.key_account {
                        let hint = format!(
                            "Get one at {}. Kept as {} in Windows Credential Manager.",
                            chosen.key_hint, account
                        );
                        wrap_text(&hint, content_w - 28.0, 1, false).len().max(1)
                    } else {
                        1
                    }
                } else {
                    1
                };
                let extra_hint_h = (hint_lines.saturating_sub(1)) as f32 * 14.0;
                let card_h = if !is_manual_provider {
                    54.0
                } else if state.provider == "Local" {
                    170.0
                } else if has_verdict {
                    194.0 + extra_hint_h
                } else {
                    168.0 + extra_hint_h
                };
                let mcard = Rect::new(left, y, content_w, card_h);
                if let Some(c) = &mut canvas {
                    c.fill_rounded_rect(mcard, 14.0, card);
                    c.stroke_rounded_rect(mcard, 14.0, 1.0, line_col);
                }

                // Provider segmented pills
                let mut sx = left + 14.0;
                let sy = y + 12.0;
                for (val, label) in MANUAL_PROVIDERS {
                    let on = state.provider == val;
                    let text = if on {
                        format!("\u{2713} {label}")
                    } else {
                        label.to_string()
                    };
                    let pw = measure_text(&text, 1, on) + 20.0;
                    let pr = Rect::new(sx, sy, pw, 28.0);
                    if let Some(c) = &mut canvas {
                        c.fill_rounded_rect(pr, 14.0, if on { action_col } else { surface });
                        if !on {
                            c.stroke_rounded_rect(pr, 14.0, 1.0, line_col);
                        }
                        c.draw_text(&text, pr.x + 10.0, pr.y + 9.0, 1, on, if on { action_txt } else { ink });
                    }
                    collector.push_control(
                        pr,
                        OnboardingAction::SelectProvider(val.into()),
                        format!("Provider: {label}"),
                        format!("Choose {label} for provider"),
                        Some(if on { "Selected" } else { "Not selected" }.into()),
                        true,
                    );
                    sx += pw + 6.0;
                }

                let mut my = sy + 38.0;
                if is_manual_provider {
                    let chosen = state.chosen_provider();
                    if state.provider == "Local" {
                        let hint = local_pull_hint(&state.model);
                        if let Some(c) = &mut canvas {
                            my += c.draw_text_wrapped(
                                &hint,
                                left + 14.0,
                                my,
                                content_w - 28.0,
                                TextStyle::new(1, false, 14.0, ink2),
                            ) + 6.0;
                        } else {
                            my += 32.0;
                        }
                    } else if let Some(account) = chosen.key_account {
                        if state.has_key() && !state.key_draft.replacing {
                            let tag_text = if state.key_check == KeyCheckPhase::Done(KeyCheckVerdict::NotVerified) {
                                "Key saved, not verified"
                            } else {
                                "Key saved in Credential Manager"
                            };
                            let tw = measure_text(tag_text, 1, true) + 30.0;
                            if let Some(c) = &mut canvas {
                                draw_status_tag(c, Rect::new(left + 14.0, my, tw, 26.0), true, tag_text, theme);
                            }
                            let rep_r = Rect::new(left + 24.0 + tw, my, 70.0, 26.0);
                            if let Some(c) = &mut canvas {
                                c.draw_text("Replace", rep_r.x + 4.0, rep_r.y + 8.0, 1, true, accent_txt);
                            }
                            collector.push_control(
                                rep_r,
                                OnboardingAction::BeginReplaceKey,
                                "Replace key".into(),
                                format!("Paste a new {} key", chosen.name),
                                None,
                                true,
                            );
                        } else {
                            let field_r = Rect::new(left + 14.0, my, content_w - 178.0, 28.0);
                            let placeholder = state.key_draft.value.is_empty();
                            let field_txt = if placeholder {
                                format!("Paste your {} key", chosen.name)
                            } else {
                                "*".repeat(state.key_draft.value.chars().count().min(28))
                            };
                            let api_focused = state.focused_field == Some(OnboardingTextField::ApiKey);
                            if let Some(c) = &mut canvas {
                                draw_field_look_interactive(
                                    c,
                                    field_r,
                                    &field_txt,
                                    placeholder,
                                    false,
                                    api_focused,
                                    api_focused && state.field_selected_all,
                                    theme,
                                );
                            }
                            collector.push_control(
                                field_r,
                                OnboardingAction::FocusField(OnboardingTextField::ApiKey),
                                format!("{} API key", chosen.name),
                                format!(
                                    "Checked with {}, then saved to Windows Credential Manager, never to a file.",
                                    chosen.name
                                ),
                                None,
                                true,
                            );
                            let btn_txt = if state.key_check == KeyCheckPhase::Checking {
                                "Checking"
                            } else {
                                "Check and save"
                            };
                            let btn_r = Rect::new(left + content_w - 154.0, my - 2.0, 140.0, 32.0);
                            let btn_enabled = state.key_draft.can_save() && state.key_check != KeyCheckPhase::Checking;
                            if let Some(c) = &mut canvas {
                                draw_secondary_button(c, btn_r, btn_txt, theme, btn_enabled);
                            }
                            collector.push_control(
                                btn_r,
                                OnboardingAction::CheckAndSaveKey,
                                "Check and save key".into(),
                                format!(
                                    "Asks {} whether the key works (a free request, no screenshot), then saves it to Windows Credential Manager",
                                    chosen.name
                                ),
                                None,
                                btn_enabled,
                            );
                        }
                        my += 34.0;

                        if let KeyCheckPhase::Done(verdict) = state.key_check {
                            collector.push_label(verdict.message().into());
                            let vcol = if verdict.saves() { ok_col } else { ink };
                            if let Some(c) = &mut canvas {
                                c.draw_text(verdict.message(), left + 14.0, my + 2.0, 1, true, vcol);
                            }
                            if matches!(verdict, KeyCheckVerdict::Unreachable | KeyCheckVerdict::Refused)
                                && state.key_draft.can_save()
                            {
                                let sw_r = Rect::new(left + content_w - 168.0, my - 2.0, 154.0, 22.0);
                                if let Some(c) = &mut canvas {
                                    c.draw_text(
                                        "Save without checking",
                                        sw_r.x + 4.0,
                                        sw_r.y + 4.0,
                                        1,
                                        true,
                                        accent_txt,
                                    );
                                }
                                collector.push_control(
                                    sw_r,
                                    OnboardingAction::SaveKeyWithoutChecking,
                                    "Save without checking".into(),
                                    format!(
                                        "Saves the key to Windows Credential Manager without asking {}",
                                        chosen.name
                                    ),
                                    None,
                                    true,
                                );
                            }
                            my += 20.0;
                        }
                        let hint = format!(
                            "Get one at {}. Kept as {} in Windows Credential Manager.",
                            chosen.key_hint, account
                        );
                        let hint_h = if let Some(c) = &mut canvas {
                            c.draw_text_wrapped(
                                &hint,
                                left + 14.0,
                                my + 2.0,
                                content_w - 28.0,
                                TextStyle::new(1, false, 14.0, ink2),
                            )
                        } else {
                            wrap_text(&hint, content_w - 28.0, 1, false).len() as f32 * 14.0
                        };
                        my += hint_h + 8.0;
                    }

                    // Model row
                    if let Some(c) = &mut canvas {
                        c.draw_text("Model", left + 14.0, my + 7.0, 1, true, ink2);
                    }
                    let model_r = Rect::new(left + 72.0, my, 240.0, 26.0);
                    let model_focused = state.focused_field == Some(OnboardingTextField::Model);
                    if let Some(c) = &mut canvas {
                        draw_field_look_interactive(
                            c,
                            model_r,
                            &state.model,
                            state.model.is_empty(),
                            false,
                            model_focused,
                            model_focused && state.field_selected_all,
                            theme,
                        );
                    }
                    collector.push_control(
                        model_r,
                        OnboardingAction::FocusField(OnboardingTextField::Model),
                        "Model name".into(),
                        format!(
                            "The model id for {}. The default is fine.",
                            state.chosen_provider().name
                        ),
                        Some(state.model.clone()),
                        true,
                    );
                    my += 32.0;

                    if state.provider == "Local" {
                        if let Some(c) = &mut canvas {
                            c.draw_text("Base URL", left + 14.0, my + 7.0, 1, true, ink2);
                        }
                        let url_r = Rect::new(left + 86.0, my, content_w - 100.0, 26.0);
                        let url_val = state.local_base_url.as_deref().unwrap_or("");
                        let url_placeholder = url_val.is_empty();
                        let url_display = if url_placeholder {
                            "http://127.0.0.1:11434"
                        } else {
                            url_val
                        };
                        let url_focused = state.focused_field == Some(OnboardingTextField::LocalBaseUrl);
                        if let Some(c) = &mut canvas {
                            draw_field_look_interactive(
                                c,
                                url_r,
                                url_display,
                                url_placeholder,
                                false,
                                url_focused,
                                url_focused && state.field_selected_all,
                                theme,
                            );
                        }
                        collector.push_control(
                            url_r,
                            OnboardingAction::FocusField(OnboardingTextField::LocalBaseUrl),
                            "Ollama base URL".into(),
                            "Optional custom Ollama endpoint URL (default http://127.0.0.1:11434).".into(),
                            Some(url_display.into()),
                            true,
                        );
                        my += 30.0;
                    }

                    if let Some(c) = &mut canvas {
                        c.draw_text(&state.data_line(&state.provider), left + 14.0, my, 1, true, ink);
                    }
                }
                y += card_h + 12.0;
            }

            // 4. Demo link / Demo status
            if state.provider == "Demo" {
                let tag_w = status_tag_width("Demo model");
                let tag_r = Rect::new(left, y, tag_w, 26.0);
                if let Some(c) = &mut canvas {
                    draw_status_tag(c, tag_r, true, "Demo model", theme);
                    c.draw_text_wrapped(
                        DEMO_LINE,
                        left + tag_w + 10.0,
                        y + 4.0,
                        content_w - tag_w - 10.0,
                        TextStyle::new(1, false, 14.0, ink2),
                    );
                }
            } else {
                let demo_txt = "Just looking? Use the Demo model";
                let dr = Rect::new(left, y, measure_text(demo_txt, 1, true) + 12.0, 24.0);
                if let Some(c) = &mut canvas {
                    c.draw_text(demo_txt, dr.x, dr.y + 6.0, 1, true, accent_txt);
                }
                collector.push_control(
                    dr,
                    OnboardingAction::UseDemoModel,
                    demo_txt.into(),
                    "A scripted model with no key and no network, for a first look".into(),
                    None,
                    true,
                );
            }
        }

        OnboardingStep::Share => {
            // Disclosure card with left accent bar
            let dtext = state.disclosure_text();
            collector.push_label(dtext.clone());
            let dlines = wrap_text(&dtext, content_w - 38.0, 1, true);
            let card_h = (dlines.len() as f32 * 16.0 + 28.0).max(60.0);
            let dcard = Rect::new(left, y, content_w, card_h);
            if let Some(c) = &mut canvas {
                c.fill_rounded_rect(dcard, 14.0, card);
                c.fill_rounded_rect(Rect::new(dcard.x, dcard.y + 12.0, 4.0, card_h - 24.0), 2.0, action_col);
                c.draw_text_wrapped(
                    &dtext,
                    dcard.x + 18.0,
                    dcard.y + 14.0,
                    content_w - 38.0,
                    TextStyle::new(1, true, 16.0, ink),
                );
            }
            y += card_h + 12.0;

            if let Some(c) = &mut canvas {
                y += c.draw_text_wrapped(
                    ON_DEVICE_SPEECH_NOTE,
                    left,
                    y,
                    content_w,
                    TextStyle::new(1, false, 15.0, ink2),
                ) + 10.0;
            } else {
                y += 30.0;
            }

            if let Some(new_line) = state.disclosure_new_line() {
                collector.push_label(new_line.clone());
                if let Some(c) = &mut canvas {
                    c.draw_text(&format!("! {new_line}"), left, y, 1, true, ink);
                }
                y += 20.0;
            }

            // Share segmented control: Whole screen vs Private mode: one app
            if let Some(c) = &mut canvas {
                c.draw_text("Share", left, y + 9.0, 1, true, ink2);
            }
            let opts = [
                (CaptureScopeChoice::WholeScreen, "Whole screen"),
                (CaptureScopeChoice::PrivateApp, "Private mode: one app"),
            ];
            let mut sx = left + 54.0;
            for (scope, label) in opts {
                let on = state.capture_mode == scope;
                let text = if on {
                    format!("\u{2713} {label}")
                } else {
                    label.to_string()
                };
                let pw = measure_text(&text, 1, on) + 24.0;
                let pr = Rect::new(sx, y, pw, 30.0);
                if let Some(c) = &mut canvas {
                    c.fill_rounded_rect(pr, 15.0, if on { action_col } else { surface });
                    if !on {
                        c.stroke_rounded_rect(pr, 15.0, 1.0, line_col);
                    }
                    c.draw_text(
                        &text,
                        pr.x + 12.0,
                        pr.y + 10.0,
                        1,
                        on,
                        if on { action_txt } else { ink },
                    );
                }
                collector.push_control(
                    pr,
                    OnboardingAction::SelectCaptureScope(scope),
                    format!("Share: {label}"),
                    format!("Choose {label} for share"),
                    Some(if on { "Selected" } else { "Not selected" }.into()),
                    true,
                );
                sx += pw + 8.0;
            }
            y += 40.0;

            if state.capture_mode == CaptureScopeChoice::PrivateApp {
                if let Some(c) = &mut canvas {
                    c.draw_text("App to share", left, y + 7.0, 1, true, ink2);
                }
                let picker_r = Rect::new(left + 96.0, y, 220.0, 26.0);
                let app_label = state.shared_app().unwrap_or("Pick an app");
                if let Some(c) = &mut canvas {
                    draw_field_look(c, picker_r, app_label, state.shared_app().is_none(), true, theme);
                }
                let next_app = state
                    .running_apps
                    .first()
                    .cloned()
                    .unwrap_or_else(|| "Microsoft Edge".into());
                collector.push_control(
                    picker_r,
                    OnboardingAction::SelectPrivateApp(next_app),
                    "App to share in Private mode".into(),
                    "Only this app's windows are sent. The rest is blacked out.".into(),
                    Some(app_label.into()),
                    true,
                );
                // Render running app chips so user can click any running app directly
                let mut ax = picker_r.x + picker_r.w + 10.0;
                for app in state.running_apps.iter().take(3) {
                    let on = state.shared_app() == Some(app.as_str());
                    let aw = measure_text(app, 1, on) + 16.0;
                    if ax + aw <= left + content_w {
                        let ar = Rect::new(ax, y, aw, 26.0);
                        if let Some(c) = &mut canvas {
                            c.fill_rounded_rect(ar, 13.0, if on { card_on } else { card });
                            c.stroke_rounded_rect(ar, 13.0, 1.0, if on { action_col } else { line_col });
                            c.draw_text(app, ar.x + 8.0, ar.y + 8.0, 1, on, ink);
                        }
                        collector.push_control(
                            ar,
                            OnboardingAction::SelectPrivateApp(app.clone()),
                            format!("Share app: {app}"),
                            format!("Share only {app} in Private mode"),
                            Some(if on { "Selected" } else { "Not selected" }.into()),
                            true,
                        );
                        ax += aw + 6.0;
                    }
                }
                y += 36.0;
                if let Some(c) = &mut canvas {
                    c.draw_text(&format!("{}.", state.sending_text()), left, y, 1, false, ink2);
                }
            } else if let Some(c) = &mut canvas {
                c.draw_text_wrapped(
                    &format!("{PRIVATE_MODE_HINT} Turn it on here or later in Settings > Privacy."),
                    left,
                    y,
                    content_w,
                    TextStyle::new(1, false, 15.0, ink2),
                );
            }
        }

        OnboardingStep::Permissions => {
            let grants = state.grants();
            let focus = PermissionFocus::rows(&grants);
            for (i, info) in WINDOWS_PERMISSIONS.iter().enumerate() {
                if focus[i] == PermissionFocus::Done {
                    let row_r = Rect::new(left, y, content_w, 42.0);
                    collector.push_label(format!("{}: allowed", info.name));
                    if let Some(c) = &mut canvas {
                        c.fill_rounded_rect(row_r, 12.0, card);
                        c.stroke_rounded_rect(row_r, 12.0, 1.5, ok_col);
                        c.draw_text(info.name, row_r.x + 16.0, row_r.y + 16.0, 1, true, ink);
                        let tag_w = status_tag_width("Allowed");
                        draw_status_tag(
                            c,
                            Rect::new(row_r.x + row_r.w - 14.0 - tag_w, row_r.y + 8.0, tag_w, 26.0),
                            true,
                            "Allowed",
                            theme,
                        );
                    }
                    y += 52.0;
                } else {
                    let current = focus[i] == PermissionFocus::Current;
                    let is_mic = i == 2;
                    let extra = if is_mic {
                        state.permissions.mic_note()
                    } else {
                        info.extra_note
                    };
                    let status_lbl = if current { "Next" } else { "Not yet" };
                    let tag_w = status_tag_width(status_lbl);
                    let tw_avail = (content_w - 64.0 - 134.0 - tag_w - 16.0).max(200.0);
                    let why_lines = wrap_text(info.why, tw_avail, 1, false).len() as f32;
                    let extra_lines = extra
                        .map(|n| wrap_text(n, tw_avail, 1, is_mic).len() as f32)
                        .unwrap_or(0.0);
                    let content_h =
                        28.0 + why_lines * 14.0 + if extra.is_some() { 4.0 + extra_lines * 13.0 } else { 0.0 } + 14.0;
                    let row_h = content_h.max(70.0);
                    let row_r = Rect::new(left, y, content_w, row_h);
                    let btn_label = if is_mic && state.permissions.microphone == MicPermissionStatus::NotAsked {
                        "Allow"
                    } else {
                        "Open Settings"
                    };
                    collector.push_label(format!("{}: not allowed yet", info.name));
                    if let Some(c) = &mut canvas {
                        c.fill_rounded_rect(row_r, 14.0, if current { card_on } else { card });
                        c.stroke_rounded_rect(
                            row_r,
                            14.0,
                            if current { 2.0 } else { 1.0 },
                            if current { action_col } else { line_col },
                        );
                        let icon_r = Rect::new(row_r.x + 14.0, row_r.y + 14.0, 38.0, 38.0);
                        c.fill_rounded_rect(icon_r, 10.0, surface);
                        let tw = measure_text(info.short_tile, 1, true);
                        c.draw_text(
                            info.short_tile,
                            icon_r.x + (icon_r.w - tw) * 0.5,
                            icon_r.y + 14.0,
                            1,
                            true,
                            ink,
                        );

                        let tx = row_r.x + 64.0;
                        c.draw_text(info.name, tx, row_r.y + 12.0, 1, true, ink);
                        let why_h = c.draw_text_wrapped(
                            info.why,
                            tx,
                            row_r.y + 28.0,
                            tw_avail,
                            TextStyle::new(1, false, 14.0, ink2),
                        );
                        if let Some(note) = extra {
                            c.draw_text_wrapped(
                                note,
                                tx,
                                row_r.y + 32.0 + why_h,
                                tw_avail,
                                TextStyle::new(1, is_mic, 13.0, if is_mic { ink } else { ink2 }),
                            );
                        }

                        draw_status_tag(
                            c,
                            Rect::new(
                                row_r.x + row_r.w - 134.0 - tag_w,
                                row_r.y + (row_h - 26.0) * 0.5,
                                tag_w,
                                26.0,
                            ),
                            false,
                            status_lbl,
                            theme,
                        );
                    }
                    let btn_r = Rect::new(row_r.x + row_r.w - 122.0, row_r.y + (row_h - 34.0) * 0.5, 108.0, 34.0);
                    if let Some(c) = &mut canvas {
                        if current {
                            draw_primary_button(c, btn_r, btn_label, theme, true);
                        } else {
                            draw_secondary_button(c, btn_r, btn_label, theme, true);
                        }
                    }
                    let ctrl_label = if btn_label == "Allow" {
                        format!("Allow {}", info.name)
                    } else {
                        format!("Open Windows Settings for {}", info.name)
                    };
                    let ctrl_hint = if is_mic {
                        format!("Opens {} in Windows Settings", info.settings_uri)
                    } else {
                        format!("Checks {} readiness in Windows Settings", info.name)
                    };
                    collector.push_control(
                        btn_r,
                        OnboardingAction::OpenPermissionSettings(i),
                        ctrl_label,
                        ctrl_hint,
                        None,
                        true,
                    );
                    y += row_h + 10.0;
                }
            }
            if state.granted_count() < 3
                && let Some(c) = &mut canvas
            {
                c.draw_text_wrapped(
                    "Not now? Continue, and turn them on later in Settings > Privacy. If Freefall restarts, setup comes right back here.",
                    left,
                    y + 4.0,
                    content_w,
                    TextStyle::new(1, false, 15.0, ink2),
                );
            }
        }

        OnboardingStep::Voice => {
            // 1. Push-to-talk shortcut keycaps + recorder + hold-to-talk test meter
            collector.push_label(format!(
                "Hold {} to talk, in any app. Change it in Settings > Shortcuts.",
                state.talk_shortcut.words()
            ));
            let mut sx = left;
            if let Some(c) = &mut canvas {
                c.draw_text("Hold", sx, y + 10.0, 1, true, ink);
            }
            sx += measure_text("Hold", 1, true) + 10.0;
            let caps = state.talk_shortcut.keycaps();
            for (i, cap) in caps.iter().enumerate() {
                if i > 0 {
                    if let Some(c) = &mut canvas {
                        c.draw_text("+", sx, y + 10.0, 1, false, ink2);
                    }
                    sx += 14.0;
                }
                let kw = (measure_text(cap, 1, true) + 20.0).max(42.0);
                let kr = Rect::new(sx, y, kw, 32.0);
                if let Some(c) = &mut canvas {
                    draw_keycap(c, kr, cap, theme);
                }
                sx += kw + 8.0;
            }
            if let Some(c) = &mut canvas {
                c.draw_text("to talk, in any app.", sx, y + 10.0, 1, true, ink);
            }

            // Shortcut recorder + hold-to-talk test buttons on right
            let rec_txt = if state.shortcut_recorder.recording {
                "Press keys..."
            } else {
                "Change key"
            };
            let rec_r = Rect::new(left + content_w - 208.0, y, 98.0, 32.0);
            let test_txt = if state.ptt_testing { "Stop test" } else { "Test mic" };
            let test_r = Rect::new(left + content_w - 102.0, y, 102.0, 32.0);
            if let Some(c) = &mut canvas {
                draw_secondary_button(c, rec_r, rec_txt, theme, true);
                draw_secondary_button(c, test_r, test_txt, theme, true);
            }
            collector.push_control(
                rec_r,
                OnboardingAction::ToggleShortcutRecorder,
                "Record talk shortcut".into(),
                "Press a new shortcut combination for Push to talk.".into(),
                Some(state.talk_shortcut.display()),
                true,
            );
            collector.push_control(
                test_r,
                OnboardingAction::ToggleHoldToTalkTest,
                "Test hold to talk microphone".into(),
                "Tests your microphone level while held.".into(),
                Some(if state.ptt_testing { "Active" } else { "Idle" }.into()),
                true,
            );
            y += 38.0;

            // Live mic test meter bar (shown when testing or recorder has error)
            if state.ptt_testing {
                let meter_r = Rect::new(left, y, content_w, 22.0);
                let level = state.mic_test_level();
                if let Some(c) = &mut canvas {
                    c.fill_rounded_rect(meter_r, 8.0, card);
                    c.stroke_rounded_rect(meter_r, 8.0, 1.0, line_col);
                    c.draw_text("Mic level", left + 10.0, y + 6.0, 1, true, ink2);
                    let bar_r = Rect::new(left + 76.0, y + 7.0, content_w - 150.0, 8.0);
                    c.fill_rounded_rect(bar_r, 4.0, line_col);
                    if level > 0.01 {
                        c.fill_rounded_rect(Rect::new(bar_r.x, bar_r.y, bar_r.w * level, bar_r.h), 4.0, ok_col);
                    }
                    c.draw_text(
                        &format!("{:.0} dB", state.mic_test_dbfs.max(-60.0)),
                        left + content_w - 64.0,
                        y + 6.0,
                        1,
                        false,
                        ink2,
                    );
                }
                y += 28.0;
            } else if let Some(err) = &state.shortcut_recorder.error {
                if let Some(c) = &mut canvas {
                    c.draw_text(err, left, y + 2.0, 1, true, accent_txt);
                }
                y += 20.0;
            }

            // 2. Speech to text (4 local models + Cloud)
            collector.push_label("Speech to text".into());
            if let Some(c) = &mut canvas {
                c.draw_text("Speech to text", left, y, 1, true, ink);
            }
            y += 20.0;

            let row_h = 54.0f32;
            let total_rows = LocalSpeechModel::ALL.len() + 1;
            let list_r = Rect::new(left, y, content_w, total_rows as f32 * row_h);
            if let Some(c) = &mut canvas {
                c.fill_rounded_rect(list_r, 14.0, card);
                c.stroke_rounded_rect(list_r, 14.0, 1.0, line_col);
            }
            for (i, m) in LocalSpeechModel::ALL.iter().enumerate() {
                let ry = y + i as f32 * row_h;
                let st = state.speech_install.state(m.id);
                let in_use = state.speech_model == m.id && st == SpeechModelState::Ready;
                if let Some(c) = &mut canvas {
                    if i > 0 {
                        c.fill_rect(Rect::new(left + 14.0, ry, content_w - 28.0, 1.0), line_col);
                    }
                    let icon_col = if in_use { accent_txt } else { ink2 };
                    if in_use {
                        c.fill_circle(left + 22.0, ry + 27.0, 8.0, accent_txt);
                        c.draw_check(left + 22.0, ry + 27.0, 8.0, 1.8, action_txt);
                    } else {
                        c.stroke_circle(left + 22.0, ry + 27.0, 7.0, 1.5, icon_col);
                    }
                    c.draw_text(m.name, left + 42.0, ry + 11.0, 1, true, ink);
                    let nw = measure_text(m.name, 1, true);
                    let meta = if m.is_default() {
                        format!("Recommended \u{00B7} {}", m.size)
                    } else {
                        m.size.to_string()
                    };
                    c.draw_text(&meta, left + 50.0 + nw, ry + 11.0, 1, false, ink2);
                    match &st {
                        SpeechModelState::Downloading(p) => {
                            let bar = Rect::new(left + 42.0, ry + 32.0, 180.0, 6.0);
                            c.fill_rounded_rect(bar, 3.0, line_col);
                            c.fill_rounded_rect(
                                Rect::new(bar.x, bar.y, bar.w * (*p as f32).clamp(0.0, 1.0), bar.h),
                                3.0,
                                action_col,
                            );
                            c.draw_text(
                                &format!("Downloading {}%", (*p * 100.0) as u32),
                                left + 232.0,
                                ry + 29.0,
                                1,
                                false,
                                ink2,
                            );
                        }
                        SpeechModelState::Failed(why) => {
                            c.draw_text(why, left + 42.0, ry + 29.0, 1, false, ink);
                        }
                        _ => {
                            c.draw_text(m.note, left + 42.0, ry + 29.0, 1, false, ink2);
                        }
                    }
                }
                let btn_r = Rect::new(left + content_w - 106.0, ry + 11.0, 94.0, 32.0);
                match st {
                    SpeechModelState::Missing | SpeechModelState::Failed(_) => {
                        let lbl = if matches!(st, SpeechModelState::Missing) {
                            "Download"
                        } else {
                            "Try again"
                        };
                        let enabled = state.speech_install.working().is_none()
                            && state.speech_available
                            && !state.speech_needs_runtime;
                        if let Some(c) = &mut canvas {
                            draw_secondary_button(c, btn_r, lbl, theme, enabled);
                        }
                        collector.push_control(
                            btn_r,
                            OnboardingAction::DownloadSpeechModel(m.id.into()),
                            format!("Download {}", m.name),
                            format!(
                                "Downloads {} once, checks every file, then keeps your voice on this PC",
                                m.size
                            ),
                            None,
                            enabled,
                        );
                    }
                    SpeechModelState::Downloading(_) => {
                        if let Some(c) = &mut canvas {
                            draw_secondary_button(c, btn_r, "Cancel", theme, true);
                        }
                        collector.push_control(
                            btn_r,
                            OnboardingAction::CancelSpeechDownload,
                            "Cancel download".into(),
                            format!("Stops the {} download. Nothing half-downloaded is kept.", m.name),
                            None,
                            true,
                        );
                    }
                    SpeechModelState::Ready => {
                        if in_use {
                            collector.push_label(format!("{}: in use", m.name));
                            if let Some(c) = &mut canvas {
                                let tw = status_tag_width("In use");
                                draw_status_tag(
                                    c,
                                    Rect::new(left + content_w - 12.0 - tw, ry + 14.0, tw, 26.0),
                                    true,
                                    "In use",
                                    theme,
                                );
                            }
                        } else {
                            if let Some(c) = &mut canvas {
                                draw_secondary_button(c, btn_r, "Use", theme, true);
                            }
                            collector.push_control(
                                btn_r,
                                OnboardingAction::UseSpeechModel(m.id.into()),
                                format!("Use {}", m.name),
                                "Already on this PC. Turns your speech into text here.".into(),
                                None,
                                true,
                            );
                        }
                    }
                    SpeechModelState::Checking | SpeechModelState::Unavailable => {}
                }
            }

            // Cloud row
            let cy = y + LocalSpeechModel::ALL.len() as f32 * row_h;
            let cloud_on = state.speech_model.is_empty();
            if let Some(c) = &mut canvas {
                c.fill_rect(Rect::new(left + 14.0, cy, content_w - 28.0, 1.0), line_col);
                if cloud_on {
                    c.fill_circle(left + 22.0, cy + 27.0, 8.0, accent_txt);
                    c.draw_check(left + 22.0, cy + 27.0, 8.0, 1.8, action_txt);
                } else {
                    c.stroke_circle(left + 22.0, cy + 27.0, 7.0, 1.5, ink2);
                }
                c.draw_text("Cloud", left + 42.0, cy + 11.0, 1, true, ink);
                c.draw_text(
                    "No download. Voice goes with your request, to the companies you agreed to.",
                    left + 42.0,
                    cy + 29.0,
                    1,
                    false,
                    ink2,
                );
            }
            if cloud_on {
                collector.push_label("Cloud speech to text: in use".into());
                if let Some(c) = &mut canvas {
                    let tw = status_tag_width("In use");
                    draw_status_tag(
                        c,
                        Rect::new(left + content_w - 12.0 - tw, cy + 14.0, tw, 26.0),
                        true,
                        "In use",
                        theme,
                    );
                }
            } else {
                let btn_r = Rect::new(left + content_w - 106.0, cy + 11.0, 94.0, 32.0);
                if let Some(c) = &mut canvas {
                    draw_secondary_button(c, btn_r, "Use", theme, true);
                }
                collector.push_control(
                    btn_r,
                    OnboardingAction::UseCloudSpeech,
                    "Use cloud speech to text".into(),
                    "Sends your voice with your request instead of keeping it on this PC".into(),
                    None,
                    true,
                );
            }
            y += list_r.h + 8.0;

            if let Some(c) = &mut canvas {
                y += c.draw_text_wrapped(
                    state.speech_note(),
                    left,
                    y,
                    content_w,
                    TextStyle::new(1, false, 14.0, ink2),
                ) + 12.0;
            } else {
                y += 30.0;
            }

            // 3. Also speak replies toggle
            let sw_r = Rect::new(left, y, content_w, 34.0);
            if let Some(c) = &mut canvas {
                draw_switch_row(
                    c,
                    sw_r,
                    "Also speak replies",
                    Some("Off by default. Answers are always written on screen; this reads them out loud too."),
                    state.voice_on,
                    theme,
                );
            }
            collector.push_control(
                sw_r,
                OnboardingAction::ToggleVoiceOn,
                "Also speak replies".into(),
                "Turns spoken replies on or off. Answers stay written on screen either way.".into(),
                Some(if state.voice_on { "On" } else { "Off" }.into()),
                true,
            );
            y += 40.0;

            if state.voice_on {
                let engines = [
                    (ReplyVoiceEngine::System, "On this PC"),
                    (ReplyVoiceEngine::OpenAi, "OpenAI"),
                ];
                let mut ex = left;
                for (eng, lbl) in engines {
                    let on = state.voice_engine == eng;
                    let text = if on { format!("\u{2713} {lbl}") } else { lbl.to_string() };
                    let pw = measure_text(&text, 1, on) + 22.0;
                    let pr = Rect::new(ex, y, pw, 28.0);
                    if let Some(c) = &mut canvas {
                        c.fill_rounded_rect(pr, 14.0, if on { action_col } else { surface });
                        if !on {
                            c.stroke_rounded_rect(pr, 14.0, 1.0, line_col);
                        }
                        c.draw_text(&text, pr.x + 11.0, pr.y + 9.0, 1, on, if on { action_txt } else { ink });
                    }
                    collector.push_control(
                        pr,
                        OnboardingAction::SelectReplyVoiceEngine(eng),
                        format!("Reply voice: {lbl}"),
                        format!("Choose {lbl} for reply voice"),
                        Some(if on { "Selected" } else { "Not selected" }.into()),
                        true,
                    );
                    ex += pw + 6.0;
                }
                let play_r = Rect::new(ex + 8.0, y - 2.0, 148.0, 32.0);
                if let Some(c) = &mut canvas {
                    draw_secondary_button(c, play_r, "Play a test reply", theme, true);
                }
                collector.push_control(
                    play_r,
                    OnboardingAction::PlayTestReply,
                    "Play a test reply".into(),
                    "Speaks one sample line in the chosen voice. No microphone needed.".into(),
                    None,
                    true,
                );
                if let Some(c) = &mut canvas {
                    c.draw_text(state.voice_note(), left, y + 36.0, 1, false, ink2);
                }
            }
        }

        OnboardingStep::Practice => {
            // 1. Show me / Run again + practice caption
            let guide_lbl = if state.guide_phase == GuidePhase::Idle {
                "Show me"
            } else {
                "Run again"
            };
            let btn_r = Rect::new(left, y, 108.0, 32.0);
            let guide_enabled = !state.guide_phase.running();
            if let Some(c) = &mut canvas {
                draw_secondary_button(c, btn_r, guide_lbl, theme, guide_enabled);
                c.draw_text(state.guide_phase.caption(), left + 120.0, y + 11.0, 1, true, ink2);
            }
            collector.push_control(
                btn_r,
                OnboardingAction::RunPracticeGuide,
                guide_lbl.into(),
                "Freefall searches a practice directory in the picture above. Nothing on your PC is touched.".into(),
                None,
                guide_enabled,
            );
            collector.push_label(format!("Practice: {}", state.guide_phase.caption()));
            y += 40.0;

            // 2. Try dry run on your own screen
            let dry_lbl = if state.has_key() {
                "Or try a dry run on your own screen".to_string()
            } else {
                format!("Or try \u{201C}{INSTANT_DEMO_TEXT}\u{201D} on your screen")
            };
            let dry_w = measure_text(&dry_lbl, 1, true) + 12.0;
            let dry_r = Rect::new(left, y, dry_w, 24.0);
            let dry_enabled = state.flow.may_send(state.facts()) && state.demo_state != DemoRunState::Running;
            if let Some(c) = &mut canvas {
                c.draw_text(&dry_lbl, dry_r.x, dry_r.y + 6.0, 1, true, accent_txt);
                if let Some(line) = state.demo_line() {
                    c.draw_text(&line, dry_r.x + dry_w + 10.0, y + 6.0, 1, false, ink2);
                }
            }
            collector.push_control(
                dry_r,
                OnboardingAction::RunScreenDryRun,
                if state.has_key() {
                    "Try a dry run on your own screen".into()
                } else {
                    format!("Try {INSTANT_DEMO_TEXT} on your screen")
                },
                "Dry run: Freefall looks and plans on your real screen, and clicks nothing.".into(),
                None,
                dry_enabled,
            );
            y += 30.0;

            // 3. Mode segments: Background vs Guide
            if let Some(c) = &mut canvas {
                c.draw_text("Mode", left, y + 9.0, 1, true, ink2);
            }
            let modes = [
                (OnboardingMode::Background, "Background: acts for you"),
                (OnboardingMode::Guide, "Guide: points, you click"),
            ];
            let mut mx = left + 48.0;
            for (m, lbl) in modes {
                let on = state.mode == m;
                let text = if on { format!("\u{2713} {lbl}") } else { lbl.to_string() };
                let pw = measure_text(&text, 1, on) + 22.0;
                let pr = Rect::new(mx, y, pw, 30.0);
                if let Some(c) = &mut canvas {
                    c.fill_rounded_rect(pr, 15.0, if on { action_col } else { surface });
                    if !on {
                        c.stroke_rounded_rect(pr, 15.0, 1.0, line_col);
                    }
                    c.draw_text(
                        &text,
                        pr.x + 11.0,
                        pr.y + 10.0,
                        1,
                        on,
                        if on { action_txt } else { ink },
                    );
                }
                collector.push_control(
                    pr,
                    OnboardingAction::SelectMode(m),
                    format!("Mode: {lbl}"),
                    format!("Choose {lbl} for mode"),
                    Some(if on { "Selected" } else { "Not selected" }.into()),
                    true,
                );
                mx += pw + 8.0;
            }
            y += 40.0;

            // 4. Safety rows (Esc twice + confirms risky)
            collector.push_label("Press Escape twice to stop everything, any time.".into());
            let risky_text = if state.confirm_risky {
                "It asks first before sends, deletes, purchases, payments and passwords."
            } else {
                "Asking first is off. Turn it on in Settings > Safety."
            };
            collector.push_label(risky_text.into());
            if let Some(c) = &mut canvas {
                draw_keycap(c, Rect::new(left, y, 36.0, 24.0), "esc", theme);
                draw_keycap(c, Rect::new(left + 40.0, y, 36.0, 24.0), "esc", theme);
                c.draw_text(
                    "Press Esc twice to stop everything, any time.",
                    left + 88.0,
                    y + 7.0,
                    1,
                    true,
                    ink,
                );
                c.draw_text("!", left + 16.0, y + 34.0, 1, true, ink);
                c.draw_text(risky_text, left + 88.0, y + 34.0, 1, true, ink);
            }
            y += 58.0;

            // 5. Launch at sign-in + Remember recent tasks card
            let switches_card = Rect::new(left, y, content_w, 86.0);
            if let Some(c) = &mut canvas {
                c.fill_rounded_rect(switches_card, 14.0, card);
                c.stroke_rounded_rect(switches_card, 14.0, 1.0, line_col);
            }
            let login_r = Rect::new(left + 12.0, y + 8.0, content_w - 24.0, 32.0);
            if let Some(c) = &mut canvas {
                draw_switch_row(
                    c,
                    login_r,
                    "Launch at sign-in",
                    state.launch_note.as_deref(),
                    state.launch_at_sign_in,
                    theme,
                );
            }
            collector.push_control(
                login_r,
                OnboardingAction::ToggleLaunchAtSignIn,
                "Launch at sign-in".into(),
                "Starts Freefall automatically when you sign in to Windows".into(),
                Some(if state.launch_at_sign_in { "On" } else { "Off" }.into()),
                true,
            );

            let mem_r = Rect::new(left + 12.0, y + 44.0, content_w - 24.0, 34.0);
            if let Some(c) = &mut canvas {
                draw_switch_row(
                    c,
                    mem_r,
                    "Remember my recent tasks",
                    Some("Kept on this PC. A short summary goes with each request."),
                    state.memory_enabled,
                    theme,
                );
            }
            collector.push_control(
                mem_r,
                OnboardingAction::ToggleMemoryEnabled,
                "Remember my recent tasks".into(),
                "Memory of your recent tasks and stated preferences".into(),
                Some(if state.memory_enabled { "On" } else { "Off" }.into()),
                true,
            );
            y += 96.0;

            // 6. Open command box shortcut line
            let open_fallback = "Open Freefall any time from its system tray icon, or from the Start menu.";
            if let Some(open) = &state.open_shortcut {
                let cap = open.display();
                let kw = (measure_text(&cap, 1, true) + 20.0).max(96.0);
                if let Some(c) = &mut canvas {
                    draw_keycap(c, Rect::new(left, y, kw, 26.0), &cap, theme);
                    c.draw_text(
                        "opens Freefall from any app, even when its tray icon is hidden.",
                        left + kw + 10.0,
                        y + 8.0,
                        1,
                        true,
                        ink,
                    );
                }
                collector.push_label(format!(
                    "Press {} to open Freefall from any app, even when its tray icon is hidden.",
                    open.words()
                ));
            } else {
                if let Some(c) = &mut canvas {
                    c.draw_text(open_fallback, left, y + 6.0, 1, true, ink);
                }
                collector.push_label(open_fallback.into());
            }
        }
    }

    // --- Footer divider & navigation bar ---
    if let Some(c) = &mut canvas {
        c.fill_rect(Rect::new(0.0, footer_top, w, 1.0), line_col);
    }
    let btn_y = footer_top + 14.0;

    if state.flow.can_go_back() {
        let back_r = Rect::new(left, btn_y + 4.0, 72.0, 30.0);
        if let Some(c) = &mut canvas {
            c.draw_text("< Back", back_r.x + 2.0, back_r.y + 10.0, 1, true, ink2);
        }
        collector.push_control(
            back_r,
            OnboardingAction::Back,
            "Back".into(),
            "Goes to the previous step. Esc also goes back.".into(),
            None,
            true,
        );
    }

    let primary_title = state.primary_title();
    let primary_w = (measure_text(primary_title, 1, true) + 40.0).max(112.0);
    let primary_r = Rect::new(w - left - primary_w, btn_y, primary_w, 38.0);
    let primary_enabled = state.primary_enabled();
    if let Some(c) = &mut canvas {
        draw_primary_button(c, primary_r, primary_title, theme, primary_enabled);
    }
    collector.push_control(
        primary_r,
        OnboardingAction::Primary,
        primary_title.into(),
        format!("{}. Return also does this.", state.primary_hint()),
        None,
        primary_enabled,
    );

    let mut right_edge = primary_r.x - 16.0;
    if state.flow.can_skip() {
        let skip_w = measure_text("Skip", 1, true) + 16.0;
        let skip_r = Rect::new(right_edge - skip_w, btn_y + 4.0, skip_w, 30.0);
        if let Some(c) = &mut canvas {
            c.draw_text("Skip", skip_r.x + 8.0, skip_r.y + 10.0, 1, true, ink2);
        }
        collector.push_control(
            skip_r,
            OnboardingAction::Skip,
            "Skip".into(),
            state.skip_hint(),
            None,
            true,
        );
        right_edge = skip_r.x - 16.0;
    }

    if let Some(note) = state.footer_note()
        && let Some(c) = &mut canvas
    {
        let nw = measure_text(&note, 1, true);
        c.draw_text(&note, right_edge - nw, btn_y + 14.0, 1, true, ink2);
    }

    // Subtle hover highlight for the hovered interactive control (zero pixel diff when hover_id is None).
    if let Some(hover_id) = state.hover_id.as_deref()
        && let Some(c) = &mut canvas
        && let Some(target) = collector.targets.iter().rev().find(|t| t.enabled && t.id == hover_id)
    {
        let tint = match theme {
            ThemeMode::Light => [201, 60, 18, 22],
            ThemeMode::Dark => [255, 154, 120, 32],
        };
        let border = match theme {
            ThemeMode::Light => [201, 60, 18, 120],
            ThemeMode::Dark => [255, 154, 120, 140],
        };
        let radius = (target.rect.h * 0.35).min(12.0);
        c.fill_rounded_rect(target.rect, radius, tint);
        c.stroke_rounded_rect(target.rect, radius, 1.0, border);
    }

    (
        OnboardingScene {
            width: WINDOW_WIDTH,
            height: WINDOW_HEIGHT,
            theme,
            targets: collector.targets,
            accessibility: collector.accessibility,
        },
        canvas,
    )
}

fn draw_primary_button(c: &mut Canvas, r: Rect, label: &str, theme: ThemeMode, enabled: bool) {
    let mut fill = ObPalette::ACTION.rgba(theme);
    let mut txt = ObPalette::ACTION_TEXT.rgba(theme);
    if !enabled {
        fill[3] = 115;
        txt[3] = 180;
    }
    c.fill_rounded_rect(r, 10.0, fill);
    let tw = measure_text(label, 1, true);
    c.draw_text(label, r.x + (r.w - tw) * 0.5, r.y + (r.h - 10.0) * 0.5, 1, true, txt);
}

fn draw_secondary_button(c: &mut Canvas, r: Rect, label: &str, theme: ThemeMode, enabled: bool) {
    let mut fill = ObPalette::CARD.rgba(theme);
    let mut border = ObPalette::LINE.rgba(theme);
    let mut txt = ObPalette::INK.rgba(theme);
    if !enabled {
        fill[3] = 115;
        border[3] = 115;
        txt[3] = 115;
    }
    c.fill_rounded_rect(r, 10.0, fill);
    c.stroke_rounded_rect(r, 10.0, 1.0, border);
    let tw = measure_text(label, 1, true);
    c.draw_text(label, r.x + (r.w - tw) * 0.5, r.y + (r.h - 10.0) * 0.5, 1, true, txt);
}

fn status_tag_width(label: &str) -> f32 {
    (measure_text(label, 1, true) + 38.0).max(74.0)
}

fn draw_status_tag(c: &mut Canvas, r: Rect, on: bool, label: &str, theme: ThemeMode) {
    let surface = ObPalette::SURFACE.rgba(theme);
    let border = if on {
        ObPalette::OK.rgba(theme)
    } else {
        ObPalette::LINE.rgba(theme)
    };
    let fg = if on {
        ObPalette::OK.rgba(theme)
    } else {
        ObPalette::INK2.rgba(theme)
    };
    c.fill_rounded_rect(r, r.h * 0.5, surface);
    c.stroke_rounded_rect(r, r.h * 0.5, 1.0, border);
    if on {
        c.fill_circle(r.x + 14.0, r.y + r.h * 0.5, 5.5, fg);
        c.draw_check(r.x + 14.0, r.y + r.h * 0.5, 6.0, 1.4, surface);
    } else {
        c.stroke_circle(r.x + 14.0, r.y + r.h * 0.5, 5.0, 1.3, fg);
    }
    c.draw_text(label, r.x + 25.0, r.y + (r.h - 10.0) * 0.5, 1, true, fg);
}

fn draw_keycap(c: &mut Canvas, r: Rect, label: &str, theme: ThemeMode) {
    c.fill_shadow(r, 8.0, 2.0, 2.0, 22);
    c.fill_rounded_rect(r, 8.0, ObPalette::SURFACE.rgba(theme));
    c.stroke_rounded_rect(r, 8.0, 1.0, ObPalette::LINE.rgba(theme));
    let tw = measure_text(label, 1, true);
    c.draw_text(
        label,
        r.x + (r.w - tw) * 0.5,
        r.y + (r.h - 10.0) * 0.5,
        1,
        true,
        ObPalette::INK.rgba(theme),
    );
}

fn draw_field_look(c: &mut Canvas, r: Rect, text: &str, placeholder: bool, menu: bool, theme: ThemeMode) {
    draw_field_look_interactive(c, r, text, placeholder, menu, false, false, theme);
}

#[allow(clippy::too_many_arguments)]
fn draw_field_look_interactive(
    c: &mut Canvas,
    r: Rect,
    text: &str,
    placeholder: bool,
    menu: bool,
    focused: bool,
    selected_all: bool,
    theme: ThemeMode,
) {
    c.fill_rounded_rect(r, 6.0, ObPalette::SURFACE.rgba(theme));
    let border_col = if focused {
        ObPalette::ACTION.rgba(theme)
    } else {
        ObPalette::LINE.rgba(theme)
    };
    c.stroke_rounded_rect(r, 6.0, if focused { 2.0 } else { 1.0 }, border_col);
    if selected_all && !placeholder && !text.is_empty() {
        let sel_w = measure_text(text, 1, false).min(r.w - 16.0).max(4.0);
        let sel_col = match theme {
            ThemeMode::Light => [201, 60, 18, 42],
            ThemeMode::Dark => [255, 154, 120, 56],
        };
        c.fill_rounded_rect(Rect::new(r.x + 6.0, r.y + 4.0, sel_w + 4.0, r.h - 8.0), 3.0, sel_col);
    }
    let col = if placeholder {
        ObPalette::INK2.rgba(theme)
    } else {
        ObPalette::INK.rgba(theme)
    };
    c.draw_text(text, r.x + 8.0, r.y + (r.h - 10.0) * 0.5, 1, false, col);
    if focused && !selected_all {
        let text_w = if placeholder { 0.0 } else { measure_text(text, 1, false) };
        let caret_x = (r.x + 9.0 + text_w).min(r.x + r.w - 6.0);
        c.fill_rect(
            Rect::new(caret_x, r.y + 5.0, 1.5, r.h - 10.0),
            ObPalette::ACTION.rgba(theme),
        );
    }
    if menu {
        c.draw_text(
            "v",
            r.x + r.w - 16.0,
            r.y + (r.h - 10.0) * 0.5,
            1,
            true,
            ObPalette::INK2.rgba(theme),
        );
    }
}

fn draw_switch_row(c: &mut Canvas, r: Rect, title: &str, detail: Option<&str>, is_on: bool, theme: ThemeMode) {
    let ink = ObPalette::INK.rgba(theme);
    let ink2 = ObPalette::INK2.rgba(theme);
    let track = if is_on {
        ObPalette::ACTION.rgba(theme)
    } else {
        ObPalette::LINE.rgba(theme)
    };
    c.draw_text(title, r.x, r.y + 4.0, 1, true, ink);
    if let Some(d) = detail {
        c.draw_text(d, r.x, r.y + 19.0, 1, false, ink2);
    }
    let state_txt = if is_on { "On" } else { "Off" };
    let sw = measure_text(state_txt, 1, true);
    let track_r = Rect::new(r.x + r.w - 38.0, r.y + (r.h - 22.0) * 0.5, 38.0, 22.0);
    c.draw_text(state_txt, track_r.x - 10.0 - sw, track_r.y + 6.0, 1, true, ink2);
    c.fill_rounded_rect(track_r, 11.0, track);
    let knob_cx = if is_on {
        track_r.x + track_r.w - 11.0
    } else {
        track_r.x + 11.0
    };
    c.fill_circle(knob_cx, track_r.y + 11.0, 9.0, [255, 255, 255, 255]);
}

// --- Decorative Sky Band Art (1:1 OnboardingArt.swift) ---

fn draw_share_art(c: &mut Canvas, hero: Rect, recipients: &[String], private_app: Option<&str>) {
    let paper = hex_rgba(0xFFFFFF, 255);
    let paper_ink = hex_rgba(0x15171C, 255);
    let paper_line = hex_rgba(0xD5D8DE, 255);
    let orange = hex_rgba(0xC93C12, 255);

    let win_r = Rect::new(150.0, hero.y + 20.0, 190.0, 112.0);
    if private_app.is_some() {
        c.fill_rounded_rect(
            Rect::new(win_r.x - 42.0, win_r.y - 12.0, 150.0, 96.0),
            10.0,
            [0, 0, 0, 210],
        );
        c.fill_rounded_rect(
            Rect::new(win_r.x + 106.0, win_r.y + 30.0, 120.0, 80.0),
            10.0,
            [0, 0, 0, 210],
        );
    }
    c.fill_shadow(win_r, 10.0, 6.0, 10.0, 42);
    c.fill_rounded_rect(win_r, 10.0, paper);
    // Window controls
    for (i, col) in [0xFF5F57u32, 0xFEBC2E, 0x28C840].into_iter().enumerate() {
        c.fill_circle(
            win_r.x + 14.0 + i as f32 * 13.0,
            win_r.y + 13.0,
            4.0,
            hex_rgba(col, 255),
        );
    }
    c.fill_rounded_rect(
        Rect::new(win_r.x + 10.0, win_r.y + 26.0, 56.0, 72.0),
        5.0,
        [0, 0, 0, 16],
    );
    for (i, lw) in [96.0f32, 80.0, 104.0, 60.0].into_iter().enumerate() {
        c.fill_rounded_rect(
            Rect::new(win_r.x + 74.0, win_r.y + 30.0 + i as f32 * 12.0, lw, 5.0),
            2.5,
            [0, 0, 0, 28],
        );
    }

    // Bottom pill ("Your screen" or "Only <app>")
    let pill_txt = match private_app {
        Some(app) => format!("Only {app}"),
        None => "Your screen".into(),
    };
    let pw = measure_text(&pill_txt, 1, true) + 20.0;
    let pill_r = Rect::new(win_r.x + (win_r.w - pw) * 0.5, win_r.y + win_r.h - 6.0, pw, 22.0);
    c.fill_rounded_rect(pill_r, 11.0, paper);
    c.stroke_rounded_rect(pill_r, 11.0, 1.0, paper_line);
    c.draw_text(&pill_txt, pill_r.x + 10.0, pill_r.y + 6.0, 1, true, paper_ink);

    // Dotted arrow to recipients
    let arrow_y = hero.y + hero.h * 0.5;
    for i in 0..5 {
        c.fill_circle(366.0 + i as f32 * 11.0, arrow_y, 2.5, [255, 255, 255, 230]);
    }
    c.draw_text("\u{2192}", 422.0, arrow_y - 5.0, 1, true, [255, 255, 255, 255]);

    // Recipient chips
    let chip_x = 448.0;
    if recipients.is_empty() {
        let chip_txt = "This PC only \u{2713}";
        let cw = measure_text(chip_txt, 1, true) + 26.0;
        let cr = Rect::new(chip_x, arrow_y - 16.0, cw, 32.0);
        c.fill_shadow(cr, 16.0, 3.0, 6.0, 30);
        c.fill_rounded_rect(cr, 16.0, paper);
        c.stroke_rounded_rect(cr, 16.0, 2.0, orange);
        c.draw_text(chip_txt, cr.x + 13.0, cr.y + 11.0, 1, true, paper_ink);
    } else {
        let count = recipients.len().min(3);
        let total_h = count as f32 * 32.0 + (count - 1) as f32 * 8.0;
        let mut cy = arrow_y - total_h * 0.5;
        for rec in recipients.iter().take(3) {
            let cw = measure_text(rec, 1, true) + 26.0;
            let cr = Rect::new(chip_x, cy, cw, 32.0);
            c.fill_shadow(cr, 16.0, 3.0, 6.0, 30);
            c.fill_rounded_rect(cr, 16.0, [255, 255, 255, 230]);
            c.draw_text(rec, cr.x + 13.0, cr.y + 11.0, 1, true, paper_ink);
            cy += 40.0;
        }
    }
}

fn draw_permissions_art(c: &mut Canvas, hero: Rect, granted: [bool; 3]) {
    let paper = hex_rgba(0xFFFFFF, 255);
    let paper_ink = hex_rgba(0x15171C, 255);
    let paper_ink2 = hex_rgba(0x50555F, 255);
    let ok = hex_rgba(0x137A50, 255);

    let tiles = [("Act", granted[0]), ("See", granted[1]), ("Hear", granted[2])];
    let tile_w = 78.0f32;
    let gap = 26.0f32;
    let total_w = 3.0 * tile_w + 2.0 * gap;
    let start_x = (hero.w - total_w) * 0.5;
    let tile_y = hero.y + 16.0;

    for (i, (word, on)) in tiles.into_iter().enumerate() {
        let tx = start_x + i as f32 * (tile_w + gap);
        let tr = Rect::new(tx, tile_y, tile_w, tile_w);
        c.fill_shadow(tr, 20.0, 5.0, 8.0, 36);
        c.fill_rounded_rect(tr, 20.0, paper);

        // Simple crisp geometric icon per tile
        let cx = tr.x + tile_w * 0.5;
        let cy = tr.y + tile_w * 0.5;
        match i {
            0 => {
                // Act: cursor arrow / tap ring
                c.stroke_circle(cx, cy - 4.0, 13.0, 2.0, paper_ink);
                c.fill_circle(cx, cy - 4.0, 4.0, paper_ink);
                c.draw_line(cx, cy + 1.0, cx, cy + 16.0, 2.6, paper_ink);
            }
            1 => {
                // See: screen frame
                c.stroke_rounded_rect(Rect::new(cx - 18.0, cy - 13.0, 36.0, 24.0), 4.0, 2.2, paper_ink);
                c.draw_line(cx - 8.0, cy + 15.0, cx + 8.0, cy + 15.0, 2.2, paper_ink);
            }
            _ => {
                // Hear: microphone capsule
                c.fill_rounded_rect(Rect::new(cx - 6.0, cy - 16.0, 12.0, 20.0), 6.0, paper_ink);
                c.draw_line(cx, cy + 8.0, cx, cy + 16.0, 2.2, paper_ink);
                c.draw_line(cx - 7.0, cy + 16.0, cx + 7.0, cy + 16.0, 2.2, paper_ink);
            }
        }

        // Top-right badge
        let bx = tr.x + tr.w - 2.0;
        let by = tr.y + 2.0;
        c.fill_circle(bx, by, 11.0, paper);
        if on {
            c.fill_circle(bx, by, 9.0, ok);
            c.draw_check(bx, by, 8.5, 2.0, paper);
        } else {
            c.stroke_circle(bx, by, 8.0, 2.0, paper_ink2);
        }

        // Caption pill beneath tile
        let pw = measure_text(word, 1, true) + 18.0;
        let pr = Rect::new(tx + (tile_w - pw) * 0.5, tile_y + tile_w + 8.0, pw, 22.0);
        c.fill_rounded_rect(pr, 11.0, [255, 255, 255, 232]);
        c.draw_text(word, pr.x + 9.0, pr.y + 6.0, 1, true, paper_ink);
    }
}

fn draw_practice_stage(c: &mut Canvas, hero: Rect, state: &OnboardingState) {
    let phase = state.guide_phase;
    let paper = hex_rgba(0xFFFFFF, 255);
    let paper_ink = hex_rgba(0x15171C, 255);
    let paper_ink2 = hex_rgba(0x50555F, 255);
    let paper_line = hex_rgba(0xD5D8DE, 255);
    let orange = hex_rgba(0xC93C12, 255);
    let ok = hex_rgba(0x137A50, 255);

    let card = Rect::new(
        PracticeStage::CARD.x,
        hero.y + PracticeStage::CARD.y,
        PracticeStage::CARD.w,
        PracticeStage::CARD.h,
    );
    c.fill_shadow(card, 12.0, 8.0, 14.0, 48);
    c.fill_rounded_rect(card, 12.0, paper);

    // Header dots + "Practice: Directory"
    for (i, col) in [0xFF5F57u32, 0xFEBC2E, 0x28C840].into_iter().enumerate() {
        c.fill_circle(card.x + 20.0 + i as f32 * 14.0, card.y + 18.0, 4.5, hex_rgba(col, 255));
    }
    c.draw_text("Practice: Directory", card.x + 62.0, card.y + 14.0, 1, true, paper_ink);

    // Search field + Search button
    let field_r = Rect::new(card.x + 16.0, card.y + 41.0, 230.0, 28.0);
    let field_active = matches!(phase, GuidePhase::ClickField | GuidePhase::Typing);
    c.fill_rounded_rect(field_r, 7.0, paper);
    c.stroke_rounded_rect(
        field_r,
        7.0,
        if field_active { 2.0 } else { 1.0 },
        if field_active { orange } else { paper_line },
    );
    let query = PracticeStage::typed_query(phase, state.guide_phase_progress);
    let qtext = if query.is_empty() { "Search people" } else { query };
    c.draw_text(
        qtext,
        field_r.x + 12.0,
        field_r.y + 9.0,
        1,
        !query.is_empty(),
        if query.is_empty() { paper_ink2 } else { paper_ink },
    );

    let search_r = Rect::new(field_r.x + 238.0, field_r.y, 76.0, 28.0);
    let search_active = phase == GuidePhase::PressSearch;
    c.fill_rounded_rect(search_r, 7.0, hex_rgba(0xEEF0F3, 255));
    c.stroke_rounded_rect(
        search_r,
        7.0,
        if search_active { 2.0 } else { 1.0 },
        if search_active { orange } else { paper_line },
    );
    let sw = measure_text("Search", 1, true);
    c.draw_text(
        "Search",
        search_r.x + (search_r.w - sw) * 0.5,
        search_r.y + 9.0,
        1,
        true,
        paper_ink,
    );

    // Result line
    let res_y = card.y + 84.0;
    if phase == GuidePhase::Done {
        c.fill_circle(card.x + 22.0, res_y + 5.0, 6.0, ok);
        c.draw_check(card.x + 22.0, res_y + 5.0, 6.5, 1.5, paper);
        c.draw_text(PracticeStage::result(phase), card.x + 34.0, res_y, 1, true, paper_ink);
    } else {
        c.draw_text(PracticeStage::result(phase), card.x + 16.0, res_y, 1, false, paper_ink2);
    }

    // Speech bubble when phase == Asked
    if phase == GuidePhase::Asked {
        let btxt = "\u{201C}Search the directory for Jev\u{201D}";
        let bw = measure_text(btxt, 1, true) + 24.0;
        let br = Rect::new(470.0, hero.y + 64.0, bw.min(hero.w - 476.0), 32.0);
        c.fill_shadow(br, 16.0, 4.0, 8.0, 36);
        c.fill_rounded_rect(br, 16.0, paper);
        c.draw_text(btxt, br.x + 12.0, br.y + 11.0, 1, true, paper_ink);
    }

    // Companion Buddy Drop with smooth eased flight tip at current animated position
    let (tx, ty) = state.practice_buddy_pos();
    c.draw_buddy_drop(tx - 4.0, hero.y + ty - 4.0, 1.4, PracticeStage::buddy_state(phase));

    // Active orange caption pill
    if phase.running() && phase != GuidePhase::Asked {
        let cap = phase.caption();
        let cw = measure_text(cap, 1, true) + 20.0;
        let cr = Rect::new((tx + 30.0).min(hero.w - cw - 8.0), hero.y + ty + 22.0, cw, 26.0);
        c.fill_rounded_rect(cr, 13.0, orange);
        c.draw_text(cap, cr.x + 10.0, cr.y + 8.0, 1, true, [255, 255, 255, 255]);
    }
}

// ============================================================================
// Pure-Rust RFC 1950 / RFC 1951 PNG Encoder (Zero External Crates)
// ============================================================================

/// Encodes an 8-bit RGBA image (`width * height * 4` bytes) into a valid PNG byte stream.
pub fn encode_png_rgba(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    assert_eq!(rgba.len(), width as usize * height as usize * 4);
    let stride = width as usize * 4;
    let mut filtered = Vec::with_capacity(height as usize * (1 + stride));
    for y in 0..height as usize {
        // Filter type 1 (Sub): turns flat UI regions and gradients into long runs of 0s.
        filtered.push(1);
        let row = &rgba[y * stride..(y + 1) * stride];
        for (i, &b) in row.iter().enumerate() {
            let left = if i >= 4 { row[i - 4] } else { 0 };
            filtered.push(b.wrapping_sub(left));
        }
    }

    let compressed = zlib_compress_fixed_lz77(&filtered);

    let mut out = Vec::with_capacity(compressed.len() + 64);
    out.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);

    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8; // bit depth
    ihdr[9] = 6; // RGBA
    ihdr[10] = 0; // deflate
    ihdr[11] = 0; // adaptive filter
    ihdr[12] = 0; // non-interlaced
    write_png_chunk(&mut out, b"IHDR", &ihdr);
    write_png_chunk(&mut out, b"IDAT", &compressed);
    write_png_chunk(&mut out, b"IEND", &[]);
    out
}

fn write_png_chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let mut crc = 0xFFFF_FFFFu32;
    for &b in kind.iter().chain(data.iter()) {
        crc = crc32_step(crc, b);
    }
    out.extend_from_slice(&(!crc).to_be_bytes());
}

fn crc32_step(mut crc: u32, byte: u8) -> u32 {
    crc ^= u32::from(byte);
    for _ in 0..8 {
        if crc & 1 != 0 {
            crc = (crc >> 1) ^ 0xEDB8_8320;
        } else {
            crc >>= 1;
        }
    }
    crc
}

fn adler32(data: &[u8]) -> u32 {
    let mut s1 = 1u32;
    let mut s2 = 0u32;
    for &b in data {
        s1 = (s1 + u32::from(b)) % 65521;
        s2 = (s2 + s1) % 65521;
    }
    (s2 << 16) | s1
}

struct BitWriter {
    buf: Vec<u8>,
    cur: u32,
    bits: u8,
}

impl BitWriter {
    fn new(cap: usize) -> Self {
        Self {
            buf: Vec::with_capacity(cap),
            cur: 0,
            bits: 0,
        }
    }

    #[inline]
    fn write_lsb(&mut self, val: u32, count: u8) {
        self.cur |= val << self.bits;
        self.bits += count;
        while self.bits >= 8 {
            self.buf.push((self.cur & 0xFF) as u8);
            self.cur >>= 8;
            self.bits -= 8;
        }
    }

    #[inline]
    fn write_msb(&mut self, val: u32, count: u8) {
        let mut rev = 0u32;
        for i in 0..count {
            if (val & (1 << (count - 1 - i))) != 0 {
                rev |= 1 << i;
            }
        }
        self.write_lsb(rev, count);
    }

    fn finish(mut self) -> Vec<u8> {
        if self.bits > 0 {
            self.buf.push((self.cur & 0xFF) as u8);
        }
        self.buf
    }
}

fn write_fixed_litlen(bw: &mut BitWriter, sym: u16) {
    match sym {
        0..=143 => bw.write_msb(0x30 + u32::from(sym), 8),
        144..=255 => bw.write_msb(0x190 + u32::from(sym - 144), 9),
        256..=279 => bw.write_msb(u32::from(sym - 256), 7),
        280..=287 => bw.write_msb(0xC0 + u32::from(sym - 280), 8),
        _ => unreachable!(),
    }
}

fn write_fixed_match(bw: &mut BitWriter, len: usize, dist: usize) {
    const LEN_BASE: [usize; 29] = [
        3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227,
        258,
    ];
    const LEN_EXTRA: [u8; 29] = [
        0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
    ];
    const DIST_BASE: [usize; 30] = [
        1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097,
        6145, 8193, 12289, 16385, 24577,
    ];
    const DIST_EXTRA: [u8; 30] = [
        0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13,
    ];

    let mut li = 28usize;
    for i in 0..28 {
        if len < LEN_BASE[i + 1] {
            li = i;
            break;
        }
    }
    write_fixed_litlen(bw, 257 + li as u16);
    let lextra = LEN_EXTRA[li];
    if lextra > 0 {
        bw.write_lsb((len - LEN_BASE[li]) as u32, lextra);
    }

    let mut di = 29usize;
    for i in 0..29 {
        if dist < DIST_BASE[i + 1] {
            di = i;
            break;
        }
    }
    bw.write_msb(di as u32, 5);
    let dextra = DIST_EXTRA[di];
    if dextra > 0 {
        bw.write_lsb((dist - DIST_BASE[di]) as u32, dextra);
    }
}

/// Fast single-block RFC 1950 zlib + RFC 1951 fixed-Huffman LZ77 encoder.
fn zlib_compress_fixed_lz77(data: &[u8]) -> Vec<u8> {
    let mut bw = BitWriter::new(data.len() / 8 + 64);
    // Zlib header: CMF=0x78 (deflate, 32K window), FLG=0x01 (check bits: 0x7801 % 31 == 0)
    bw.buf.push(0x78);
    bw.buf.push(0x01);
    // BFINAL=1, BTYPE=01 (fixed Huffman)
    bw.write_lsb(1, 1);
    bw.write_lsb(1, 2);

    const HASH_BITS: usize = 15;
    const HASH_SIZE: usize = 1 << HASH_BITS;
    let mut head = vec![u32::MAX; HASH_SIZE];
    let hash3 = |slice: &[u8]| -> usize {
        let v = (usize::from(slice[0]) << 16) | (usize::from(slice[1]) << 8) | usize::from(slice[2]);
        ((v.wrapping_mul(2_654_435_761)) >> (32 - HASH_BITS)) & (HASH_SIZE - 1)
    };

    let n = data.len();
    let mut i = 0usize;
    while i < n {
        let mut best_len = 0usize;
        let mut best_dist = 0usize;

        // Fast check for immediate RLE / previous pixel match (dist = 1 or 4)
        if i >= 1 && i + 3 <= n {
            for cand_dist in [1usize, 4usize] {
                if i >= cand_dist && data[i - cand_dist] == data[i] {
                    let max_l = (n - i).min(258);
                    let mut l = 0;
                    while l < max_l && data[i - cand_dist + l] == data[i + l] {
                        l += 1;
                    }
                    if l >= 3 && l > best_len {
                        best_len = l;
                        best_dist = cand_dist;
                    }
                }
            }
        }

        if i + 3 <= n {
            let h = hash3(&data[i..i + 3]);
            let prev = head[h];
            head[h] = i as u32;
            if prev != u32::MAX && best_len < 32 {
                let p = prev as usize;
                let dist = i - p;
                if (1..=32768).contains(&dist) {
                    let max_l = (n - i).min(258);
                    let mut l = 0;
                    while l < max_l && data[p + l] == data[i + l] {
                        l += 1;
                    }
                    if l >= 3 && l > best_len {
                        best_len = l;
                        best_dist = dist;
                    }
                }
            }
        }

        if best_len >= 3 {
            write_fixed_match(&mut bw, best_len, best_dist);
            let end = i + best_len;
            let mut k = i + 1;
            while k < end && k + 3 <= n {
                let h = hash3(&data[k..k + 3]);
                head[h] = k as u32;
                k += 1;
            }
            i = end;
        } else {
            write_fixed_litlen(&mut bw, u16::from(data[i]));
            i += 1;
        }
    }

    write_fixed_litlen(&mut bw, 256); // end of block
    let mut out = bw.finish();
    out.extend_from_slice(&adler32(data).to_be_bytes());
    out
}

// ============================================================================
// 10. `--render-onboarding DIR` & `--shot` Harness (15 Shots x Light & Dark)
// ============================================================================

/// A reproducible onboarding render scenario (1:1 `OnboardingRender.Shot`).
pub struct OnboardingShot {
    pub name: &'static str,
    pub step: OnboardingStep,
    pub guide: GuidePhase,
    pub grants: Option<[bool; 3]>,
    pub key_check: KeyCheckPhase,
    pub manual_open: Option<bool>,
    pub speech: SpeechInstall,
    pub setup: fn(&mut OnboardingState),
}

fn accounts_map(signed_in: &[AgentCli]) -> BTreeMap<AgentCli, AgentAccountStatus> {
    AgentCli::ALL
        .into_iter()
        .map(|cli| {
            (
                cli,
                if signed_in.contains(&cli) {
                    AgentAccountStatus::SignedIn
                } else {
                    AgentAccountStatus::Missing
                },
            )
        })
        .collect()
}

fn reset_for_shot(s: &mut OnboardingState) {
    *s = OnboardingState::new_first_run();
    s.provider = "OpenAI".into();
    s.model = "gpt-6-luna".into();
    s.chatgpt_sign_in = ChatGptSignIn::Missing;
    s.agent_accounts = accounts_map(&[]);
    s.speech_model.clear();
    s.capture_mode = CaptureScopeChoice::WholeScreen;
    s.private_app.clear();
    s.mode = OnboardingMode::Background;
    s.voice_on = false;
    s.voice_engine = ReplyVoiceEngine::System;
    s.confirm_risky = true;
    s.demo_state = DemoRunState::Idle;
    let rec = s.shown_recipients();
    s.consent = DisclosureConsent::new(Some(rec.into_iter().collect()));
}

/// All 15 canonical onboarding shot definitions (`OnboardingRender.shots`).
pub fn all_onboarding_shots() -> Vec<OnboardingShot> {
    vec![
        OnboardingShot {
            name: "1-agent",
            step: OnboardingStep::Agent,
            guide: GuidePhase::Idle,
            grants: Some([true, false, false]),
            key_check: KeyCheckPhase::Idle,
            manual_open: None,
            speech: SpeechInstall::preview(&[], None),
            setup: |s| {
                s.agent_accounts = accounts_map(&[AgentCli::Codex, AgentCli::Claude, AgentCli::Antigravity]);
                s.chatgpt_sign_in = ChatGptSignIn::ChatGpt;
            },
        },
        OnboardingShot {
            name: "1-agent-chatgpt",
            step: OnboardingStep::Agent,
            guide: GuidePhase::Idle,
            grants: Some([true, false, false]),
            key_check: KeyCheckPhase::Idle,
            manual_open: None,
            speech: SpeechInstall::preview(&[], None),
            setup: |s| {
                s.agent_accounts = accounts_map(&[AgentCli::Codex, AgentCli::Claude]);
                s.chatgpt_sign_in = ChatGptSignIn::ChatGpt;
                s.provider = CHATGPT_PROVIDER_NAME.into();
                s.model = "default".into();
            },
        },
        OnboardingShot {
            name: "1-agent-manual",
            step: OnboardingStep::Agent,
            guide: GuidePhase::Idle,
            grants: Some([true, false, false]),
            key_check: KeyCheckPhase::Done(KeyCheckVerdict::Refused),
            manual_open: None,
            speech: SpeechInstall::preview(&[], None),
            setup: |s| {
                s.agent_accounts = accounts_map(&[]);
                s.provider = "Anthropic".into();
                s.model = provider_by_name("Anthropic").default_model.into();
            },
        },
        OnboardingShot {
            name: "1-agent-checking",
            step: OnboardingStep::Agent,
            guide: GuidePhase::Idle,
            grants: Some([true, false, false]),
            key_check: KeyCheckPhase::Idle,
            manual_open: None,
            speech: SpeechInstall::preview(&[], None),
            setup: |s| {
                s.agent_accounts = AgentCli::ALL
                    .into_iter()
                    .map(|c| (c, AgentAccountStatus::Checking))
                    .collect();
            },
        },
        OnboardingShot {
            name: "1-share",
            step: OnboardingStep::Share,
            guide: GuidePhase::Idle,
            grants: Some([true, false, false]),
            key_check: KeyCheckPhase::Idle,
            manual_open: None,
            speech: SpeechInstall::preview(&[], None),
            setup: |_| {},
        },
        OnboardingShot {
            name: "1-share-private",
            step: OnboardingStep::Share,
            guide: GuidePhase::Idle,
            grants: Some([true, false, false]),
            key_check: KeyCheckPhase::Idle,
            manual_open: None,
            speech: SpeechInstall::preview(&[], None),
            setup: |s| {
                s.capture_mode = CaptureScopeChoice::PrivateApp;
                s.private_app = "Microsoft Edge".into();
            },
        },
        OnboardingShot {
            name: "2-permissions",
            step: OnboardingStep::Permissions,
            guide: GuidePhase::Idle,
            grants: Some([true, false, false]),
            key_check: KeyCheckPhase::Idle,
            manual_open: None,
            speech: SpeechInstall::preview(&[], None),
            setup: |_| {},
        },
        OnboardingShot {
            name: "2-permissions-none",
            step: OnboardingStep::Permissions,
            guide: GuidePhase::Idle,
            grants: Some([false, false, false]),
            key_check: KeyCheckPhase::Idle,
            manual_open: None,
            speech: SpeechInstall::preview(&[], None),
            setup: |_| {},
        },
        OnboardingShot {
            name: "2-permissions-all",
            step: OnboardingStep::Permissions,
            guide: GuidePhase::Idle,
            grants: Some([true, true, true]),
            key_check: KeyCheckPhase::Idle,
            manual_open: None,
            speech: SpeechInstall::preview(&[], None),
            setup: |_| {},
        },
        OnboardingShot {
            name: "3-voice",
            step: OnboardingStep::Voice,
            guide: GuidePhase::Idle,
            grants: Some([true, false, false]),
            key_check: KeyCheckPhase::Idle,
            manual_open: None,
            speech: SpeechInstall::preview(&[], None),
            setup: |_| {},
        },
        OnboardingShot {
            name: "3-voice-downloading",
            step: OnboardingStep::Voice,
            guide: GuidePhase::Idle,
            grants: Some([true, false, false]),
            key_check: KeyCheckPhase::Idle,
            manual_open: None,
            speech: SpeechInstall::preview(&["whisper:small"], Some((LocalSpeechModel::DEFAULT_ID, 0.68))),
            setup: |_| {},
        },
        OnboardingShot {
            name: "3-voice-ready",
            step: OnboardingStep::Voice,
            guide: GuidePhase::Idle,
            grants: Some([true, false, false]),
            key_check: KeyCheckPhase::Idle,
            manual_open: None,
            speech: SpeechInstall::preview(&[LocalSpeechModel::DEFAULT_ID], None),
            setup: |s| {
                s.speech_model = LocalSpeechModel::DEFAULT_ID.into();
                s.voice_on = true;
            },
        },
        OnboardingShot {
            name: "4-practice",
            step: OnboardingStep::Practice,
            guide: GuidePhase::Idle,
            grants: Some([true, false, false]),
            key_check: KeyCheckPhase::Idle,
            manual_open: None,
            speech: SpeechInstall::preview(&[], None),
            setup: |_| {},
        },
        OnboardingShot {
            name: "4-practice-typing",
            step: OnboardingStep::Practice,
            guide: GuidePhase::Typing,
            grants: Some([true, false, false]),
            key_check: KeyCheckPhase::Idle,
            manual_open: None,
            speech: SpeechInstall::preview(&[], None),
            setup: |_| {},
        },
        OnboardingShot {
            name: "4-practice-done",
            step: OnboardingStep::Practice,
            guide: GuidePhase::Done,
            grants: Some([true, false, false]),
            key_check: KeyCheckPhase::Idle,
            manual_open: None,
            speech: SpeechInstall::preview(&[], None),
            setup: |_| {},
        },
    ]
}

fn state_for_shot(shot: &OnboardingShot) -> OnboardingState {
    let mut s = OnboardingState::new_first_run();
    reset_for_shot(&mut s);
    (shot.setup)(&mut s);
    s.flow = OnboardingFlow::walked(shot.step);
    s.guide_phase = shot.guide;
    s.preview_grants = shot.grants;
    s.key_check = shot.key_check;
    s.manual_open = shot.manual_open;
    s.speech_install = shot.speech.clone();
    s
}

/// `--render-onboarding DIR`: renders all 15 onboarding states in both Light & Dark themes
/// (`30` crisp `720x700` PNG files) without touching any user settings or credentials.
pub fn render_onboarding_dir(dir: &Path) -> Result<Vec<PathBuf>, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let mut written = Vec::with_capacity(30);
    for shot in all_onboarding_shots() {
        let state = state_for_shot(&shot);
        for theme in ThemeMode::ALL {
            let png = render_onboarding_png(&state, theme);
            let file = dir.join(format!("{}-{}.png", shot.name, theme.slug()));
            std::fs::write(&file, &png).map_err(|e| format!("cannot write {}: {e}", file.display()))?;
            written.push(file);
        }
    }
    Ok(written)
}

/// `--shot onboarding[-<name>]`: renders a single named onboarding PNG (720x700).
pub fn render_named_shot(name: &str, theme: ThemeMode, out_path: &Path) -> Result<(), String> {
    if let Some(parent) = out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
    }
    let shots = all_onboarding_shots();
    let state = if let Some(shot) = shots.iter().find(|s| s.name == name) {
        state_for_shot(shot)
    } else {
        let stripped = name.strip_prefix("onboarding").unwrap_or(name).trim_start_matches('-');
        let step = OnboardingStep::from_shot_name(stripped);
        let mut s = OnboardingState::new_first_run();
        reset_for_shot(&mut s);
        s.flow = OnboardingFlow::walked(step);
        s.preview_grants = Some([true, false, false]);
        s
    };
    let png = render_onboarding_png(&state, theme);
    std::fs::write(out_path, &png).map_err(|e| format!("cannot write {}: {e}", out_path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ob_palette_passes_wcag_aa_in_light_and_dark() {
        assert!((ObPalette::contrast(0x000000, 0xFFFFFF) - 21.0).abs() < 0.01);
        for (name, text, bg) in ObPalette::TEXT_PAIRS {
            let light = ObPalette::contrast(text.light, bg.light);
            let dark = ObPalette::contrast(text.dark, bg.dark);
            assert!(light >= 4.5, "{name} light contrast {light:.2} < 4.5");
            assert!(dark >= 4.5, "{name} dark contrast {dark:.2} < 4.5");
        }
        for stop in ObPalette::SKY_LIGHT {
            assert!(ObPalette::contrast(ObPalette::HERO_INK.light, stop) >= 4.5);
        }
        for stop in ObPalette::SKY_DARK {
            assert!(ObPalette::contrast(ObPalette::HERO_INK.dark, stop) >= 4.5);
        }
        assert!(ObPalette::contrast(ObPalette::ACTION.light, ObPalette::SURFACE.light) >= 3.0);
        assert!(ObPalette::contrast(ObPalette::ACTION.dark, ObPalette::SURFACE.dark) >= 3.0);
        assert!(ObPalette::contrast(ObPalette::OK.light, ObPalette::CARD.light) >= 3.0);
        assert!(ObPalette::contrast(ObPalette::OK.dark, ObPalette::CARD.dark) >= 3.0);
    }

    #[test]
    fn png_encoder_writes_valid_header_and_dimensions() {
        let state = OnboardingState::new_first_run();
        let bytes = render_onboarding_png(&state, ThemeMode::Light);
        assert_eq!(&bytes[0..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
        assert_eq!(&bytes[12..16], b"IHDR");
        let w = u32::from_be_bytes(bytes[16..20].try_into().unwrap());
        let h = u32::from_be_bytes(bytes[20..24].try_into().unwrap());
        assert_eq!((w, h), (WINDOW_WIDTH, WINDOW_HEIGHT));
        assert!(bytes.ends_with(&[0, 0, 0, 0, b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82]));
    }

    #[test]
    fn render_onboarding_rgba_scaled_125_scales_buffer_and_keeps_logical_layout() {
        let state = OnboardingState::new_first_run();
        let base_rgba = render_onboarding_rgba(&state, ThemeMode::Light);
        assert_eq!(base_rgba.len(), (WINDOW_WIDTH * WINDOW_HEIGHT * 4) as usize);

        let (w, h, scaled_rgba) = render_onboarding_rgba_scaled(&state, ThemeMode::Light, 1.25);
        assert_eq!(
            (w, h),
            (
                (WINDOW_WIDTH as f32 * 1.25).round() as u32,
                (WINDOW_HEIGHT as f32 * 1.25).round() as u32
            )
        );
        assert_eq!(scaled_rgba.len(), (w * h * 4) as usize);

        // Layout targets stay strictly in logical 720x700 DIPs.
        let scene = layout_onboarding(&state, ThemeMode::Light);
        assert!(!scene.targets.is_empty());
        for t in &scene.targets {
            assert!(t.rect.x >= 0.0 && t.rect.x + t.rect.w <= WINDOW_WIDTH as f32 + 1.0);
            assert!(t.rect.y >= 0.0 && t.rect.y + t.rect.h <= WINDOW_HEIGHT as f32 + 1.0);
        }
    }

    #[test]
    fn onboarding_cjk_measurement_and_wrapping_avoid_leading_closing_punct() {
        assert!(is_cjk_wide('汉'));
        assert!(is_cjk_wide('カ'));
        assert!(is_cjk_wide('한'));
        assert!(is_cjk_wide('。'));
        assert!(!is_cjk_wide('Z'));

        let w = measure_text("你好世界", 1, false);
        assert!((w - 4.0 * 9.5).abs() < 0.01);

        let text = "欢迎使用桌面助手，请先授予所需权限。";
        let lines = wrap_text(text, 48.0, 1, false);
        assert!(lines.len() >= 3, "expected CJK lines to wrap, got {lines:?}");
        for line in &lines {
            let first = line.chars().next().unwrap();
            assert!(
                !is_cjk_closing_punct(first),
                "wrapped line started with closing punct: {line:?} in {lines:?}"
            );
        }
        assert_eq!(lines.concat(), text);
    }
}
