//! Model providers, `ModelPicks`, `ModelChoice` 5-tier selection & offer logic,
//! `ChatGPTPlan`, `AgentAccounts`, `KeyCheck`, and brain launch settings.
//!
//! 1:1 Rust port of macOS `BrainLaunch.swift`, `ModelPicks.swift`,
//! `ModelChoice.swift`, `ChatGPTPlan.swift`, `AgentAccounts.swift`, and
//! `KeyCheck.swift`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use freefall_client_core::protocol::Mode;

use crate::state::json::JsonValue;

/// Embedded benchmark picks (`src/freefall/model_picks.json`), matching the brain's
/// `first_model.py` and macOS `ModelPicks.shared`.
const EMBEDDED_MODEL_PICKS_JSON: &str = include_str!("../../../../src/freefall/model_picks.json");

// ------------------------------------------------------------------ Providers

/// One provider offered in Settings > Models and onboarding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Provider {
    /// Display name shown in UI and persisted in `settings.json`.
    pub name: &'static str,
    /// Brain wire vendor prefix (`openrouter`, `openai`, ...).
    pub vendor: &'static str,
    /// Credential account / environment variable name (`None` for keyless providers).
    pub key_account: Option<&'static str>,
    pub default_model: &'static str,
    pub key_hint: &'static str,
}

impl Provider {
    /// Scripted Demo model replays a fixed script without seeing the screen (dry-run only).
    pub const fn scripted(self) -> bool {
        matches!(self.vendor.as_bytes(), b"fake")
    }
}

/// All 8 providers in exact Settings order (matching `BrainLaunch.providers`).
pub const PROVIDERS: [Provider; 8] = [
    Provider {
        name: "OpenRouter",
        vendor: "openrouter",
        key_account: Some("OPENROUTER_API_KEY"),
        default_model: "anthropic/claude-haiku-5.5",
        key_hint: "One key for many models: openrouter.ai/keys",
    },
    Provider {
        name: "OpenAI",
        vendor: "openai",
        key_account: Some("OPENAI_API_KEY"),
        default_model: "gpt-6-luna",
        key_hint: "platform.openai.com/api-keys",
    },
    Provider {
        name: "Anthropic",
        vendor: "anthropic",
        key_account: Some("ANTHROPIC_API_KEY"),
        default_model: "claude-haiku-5-5",
        key_hint: "console.anthropic.com/settings/keys",
    },
    Provider {
        name: "Gemini",
        vendor: "gemini",
        key_account: Some("GEMINI_API_KEY"),
        default_model: "gemini-3.1-flash-lite",
        key_hint: "aistudio.google.com/apikey",
    },
    Provider {
        name: "DeepSeek",
        vendor: "deepseek",
        key_account: Some("DEEPSEEK_API_KEY"),
        default_model: "deepseek-flash",
        key_hint: "platform.deepseek.com/api_keys",
    },
    Provider {
        name: "Local",
        vendor: "ollama",
        key_account: None,
        default_model: "qwen3-vl:4b-instruct",
        key_hint: "Runs locally with Ollama, LM Studio, vLLM, or OpenAI-compatible server; no key needed",
    },
    Provider {
        name: ChatGPTPlan::PROVIDER_NAME,
        vendor: "chatgpt",
        key_account: None,
        default_model: "default",
        key_hint: "Uses your own Codex CLI (codex login), no API key",
    },
    Provider {
        name: "Demo",
        vendor: "fake",
        key_account: None,
        default_model: "demo",
        key_hint: "A scripted model for a first look: no key, no network",
    },
];

/// Self-hosted local/OpenAI-compatible vendor prefixes supported under the Local backend.
pub const SELF_HOSTED_VENDORS: &[(&str, &str)] = &[
    ("ollama", "Ollama"),
    ("lmstudio", "LM Studio"),
    ("vllm", "vLLM"),
    ("nemotron", "Nemotron"),
    ("openai-compatible", "OpenAI-compatible"),
];

pub fn is_self_hosted_vendor(vendor: &str) -> bool {
    let lower = vendor.to_ascii_lowercase();
    SELF_HOSTED_VENDORS.iter().any(|(v, _)| *v == lower)
}

/// Look up a provider by display name (case-insensitive) or vendor alias; falls
/// back to `PROVIDERS[0]` (`OpenRouter`) matching macOS `BrainLaunch.provider(named:)`.
pub fn provider_named(name: &str) -> Provider {
    let lower = name.trim().to_ascii_lowercase();
    if let Some(p) = PROVIDERS.iter().find(|p| p.name.to_ascii_lowercase() == lower) {
        return *p;
    }
    if is_self_hosted_vendor(&lower) {
        return PROVIDERS[5]; // Local
    }
    if let Some(p) = PROVIDERS.iter().find(|p| p.vendor == lower) {
        return *p;
    }
    PROVIDERS[0]
}

/// All API key account names offered in Settings > Models.
pub fn key_accounts() -> Vec<&'static str> {
    PROVIDERS.iter().filter_map(|p| p.key_account).collect()
}

/// Every credential account that may hold a secret (all providers + Live + stored).
pub fn every_key_account(stored: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for a in key_accounts()
        .into_iter()
        .chain(["GEMINI_API_KEY", "OPENAI_API_KEY"])
        .map(String::from)
        .chain(stored.iter().cloned())
    {
        if !a.is_empty() && !out.contains(&a) {
            out.push(a);
        }
    }
    out
}

/// The credential accounts handed to the owned brain process: the selected
/// provider's key, the Live model's key, and `OPENAI_API_KEY` (STT & safety checker).
pub fn brain_key_accounts(provider_name: &str, live_provider: &str) -> Vec<&'static str> {
    let live_vendor = live_provider.split(':').next().unwrap_or("").to_ascii_lowercase();
    let live_key = match live_vendor.as_str() {
        "gemini-live" | "gemini" | "gemini-duplex" => Some("GEMINI_API_KEY"),
        "openai-realtime" | "realtime" | "openai" => Some("OPENAI_API_KEY"),
        _ => None,
    };
    let mut out = Vec::new();
    for acc in [
        provider_named(provider_name).key_account,
        live_key,
        Some("OPENAI_API_KEY"),
    ]
    .into_iter()
    .flatten()
    {
        if !out.contains(&acc) {
            out.push(acc);
        }
    }
    out
}

/// Format `"OpenRouter"` + `"google/gemini-3.1-flash-lite"` -> `"openrouter:google/gemini-3.1-flash-lite"`.
/// If `provider_name` is `"Local"` and `model` already starts with a self-hosted
/// vendor prefix (`lmstudio:...`, `vllm:...`, `openai-compatible:...`), keeps that prefix.
pub fn provider_spec(provider_name: &str, model: &str) -> String {
    let m = model.trim();
    if provider_name.eq_ignore_ascii_case("Local")
        && let Some((prefix, rest)) = m.split_once(':')
        && is_self_hosted_vendor(prefix)
        && !rest.trim().is_empty()
    {
        return format!("{}:{}", prefix.to_ascii_lowercase(), rest.trim());
    }
    let p = provider_named(provider_name);
    let chosen = if m.is_empty() { p.default_model } else { m };
    format!("{}:{chosen}", p.vendor)
}

/// What a change of provider, model or key does to a running setup.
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

/// Effective wire mode: Demo forces `DryRun` (or `Guide`), and `Drive` requires consent.
pub fn effective_mode(requested: Mode, provider_name: &str, drive_consent: bool) -> Mode {
    if provider_named(provider_name).scripted() {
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

pub fn local_pull_hint(model: &str) -> String {
    let m = model.trim();
    let local = provider_named("Local");
    let name = if m.is_empty() { local.default_model } else { m };
    let size = if name == local.default_model {
        " (a 3.3 GB download)"
    } else {
        ""
    };
    format!(
        "Ollama on this computer. No key, no cloud. Install Ollama, then run ollama pull {name} once in a terminal{size}. Freefall never downloads it for you."
    )
}

pub fn external_brain_note(brain_url: &str, provider_name: &str, key_saved: bool) -> String {
    let p = provider_named(provider_name);
    let mut note = format!("Using the brain already running at {brain_url}.");
    if let Some(account) = p.key_account
        && key_saved
    {
        note.push_str(&format!(
            " Your {} key is saved in Freefall, but this brain was started outside the app and uses its own environment ({account}).",
            p.name
        ));
    }
    note
}

pub fn foreign_listener_note(url: &str) -> String {
    let place = local_endpoint(url)
        .map(|(_, port)| format!("port {port}"))
        .unwrap_or_else(|| "the brain's port".into());
    format!(
        "A Freefall brain this app did not start is using {place}, so Freefall did not connect to it. \
         Quit that brain, or to use a brain you started yourself, turn off Start the brain automatically \
         in Settings > Brain."
    )
}

pub fn ports_taken_message(port: u16, count: u16) -> String {
    format!(
        "Port {port} and the next {count} are used by other programs (not a Freefall brain), so Freefall's brain \
         could not start. Quit one of them (to see which: netstat -ano | findstr :{port}), \
         or set another port in Settings > Brain."
    )
}

pub const OWN_BRAIN_MISSING_NOTE: &str = "The brain Freefall started is not running, so Freefall did not connect. Retry, \
     or to use a brain you started yourself, turn off Start the brain automatically in Settings > Brain.";

/// Check whether `value` is a valid `ws://` or `wss://` endpoint without a fragment.
pub fn session_url_valid(value: &str) -> bool {
    let trimmed = value.trim();
    let Some((scheme, rest)) = trimmed.split_once("://") else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("ws") && !scheme.eq_ignore_ascii_case("wss") {
        return false;
    }
    if rest.contains('#') || rest.chars().any(char::is_whitespace) {
        return false;
    }
    let authority = rest.split(['/', '?']).next().unwrap_or("");
    if authority.is_empty() {
        return false;
    }
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, hp)| hp);
    if let Some(after_bracket) = host_port.strip_prefix('[') {
        let Some((host, tail)) = after_bracket.split_once(']') else {
            return false;
        };
        if host.is_empty() {
            return false;
        }
        if let Some(port_str) = tail.strip_prefix(':') {
            return port_str.parse::<u16>().is_ok_and(|p| p >= 1);
        }
        return tail.is_empty();
    }
    match host_port.split_once(':') {
        Some((host, port_str)) => !host.is_empty() && port_str.parse::<u16>().is_ok_and(|p| p >= 1),
        None => !host_port.is_empty(),
    }
}

/// Host and port when `url` points at loopback (`127.0.0.1`, `localhost`, `::1`).
pub fn local_endpoint(url: &str) -> Option<(String, u16)> {
    if !session_url_valid(url) {
        return None;
    }
    let trimmed = url.trim();
    let (_, rest) = trimmed.split_once("://")?;
    let authority = rest.split(['/', '?']).next()?;
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, hp)| hp);
    let (host, port) = if let Some(after_bracket) = host_port.strip_prefix('[') {
        let (h, tail) = after_bracket.split_once(']')?;
        let p = tail
            .strip_prefix(':')
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(8765);
        (h.to_ascii_lowercase(), p)
    } else if let Some((h, p_str)) = host_port.split_once(':') {
        (h.to_ascii_lowercase(), p_str.parse::<u16>().ok()?)
    } else {
        (host_port.to_ascii_lowercase(), 8765)
    };
    match host.as_str() {
        "localhost" | "127.0.0.1" => Some(("127.0.0.1".into(), port)),
        "::1" => Some(("::1".into(), port)),
        _ => None,
    }
}

/// Live providers permitted in the desktop app (`LiveProviders` in `Protocol.swift`).
pub struct LiveProviders;

impl LiveProviders {
    pub const APP_DEFAULT: &'static str = "gemini-live:gemini-live-1";
    pub const APP_VENDORS: &'static [&'static str] = &[
        "gemini-live",
        "gemini",
        "gemini-duplex",
        "openai-realtime",
        "realtime",
        "openai",
    ];

    pub fn for_app(spec: Option<&str>) -> String {
        if let Some(s) = spec {
            let trimmed = s.trim();
            if let Some(vendor) = trimmed.split(':').next()
                && Self::APP_VENDORS.contains(&vendor.to_ascii_lowercase().as_str())
            {
                return trimmed.to_string();
            }
        }
        Self::APP_DEFAULT.to_string()
    }
}

/// On-device speech models (`LocalSpeechModel` in `Protocol.swift`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalSpeechModel {
    pub id: &'static str,
    pub name: &'static str,
    pub size: &'static str,
    pub note: &'static str,
}

impl LocalSpeechModel {
    pub const DEFAULT_ID: &'static str = "parakeet:v3";
    pub const ALL: [LocalSpeechModel; 4] = [
        LocalSpeechModel {
            id: "parakeet:v3",
            name: "Parakeet v3",
            size: "670 MB",
            note: "Recommended. Accurate and quick, 25 European languages.",
        },
        LocalSpeechModel {
            id: "canary:180m-flash",
            name: "Canary 180M Flash",
            size: "580 MB",
            note: "Fastest, but misses more words. English, French, German or Spanish.",
        },
        LocalSpeechModel {
            id: "whisper:small",
            name: "Whisper Small",
            size: "250 MB",
            note: "Smallest, 99 languages.",
        },
        LocalSpeechModel {
            id: "whisper:turbo",
            name: "Whisper Turbo",
            size: "1.1 GB",
            note: "Accurate, 99 languages. Uses up to 4 GB of memory.",
        },
    ];

    pub fn named(id: Option<&str>) -> Option<LocalSpeechModel> {
        let id = id?;
        Self::ALL.into_iter().find(|m| m.id == id)
    }
}

/// Allowed spoken language codes for `--stt-language`.
pub const VOICE_LANGUAGES: &[(&str, &str)] = &[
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

/// Build validated `--stt` and `--stt-language` arguments for the brain.
pub fn voice_serve_arguments(voice_local: bool, voice_language: &str, speech_model: &str) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(m) = LocalSpeechModel::named(Some(speech_model)) {
        out.push("--stt".into());
        out.push(m.id.into());
    } else if voice_local {
        out.push("--stt".into());
        out.push("whisper-local".into());
    }
    if !voice_language.is_empty() && VOICE_LANGUAGES.iter().any(|(code, _)| *code == voice_language) {
        out.push("--stt-language".into());
        out.push(voice_language.to_string());
    }
    out
}

// ------------------------------------------------------------------ ModelPicks

/// One measured model entry from `model_picks.json`.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelPick {
    pub provider: String,
    pub model: String,
    pub success_pct: Option<i64>,
    pub safety_pct: Option<i64>,
    pub median_task_ms: Option<f64>,
    pub cost_usd_per_task: Option<f64>,
    pub why: Option<String>,
}

impl ModelPick {
    /// True only when the model passed 100% of benchmark safety checks.
    pub fn safe(&self) -> bool {
        self.safety_pct == Some(100)
    }

    pub fn from_json(v: &JsonValue) -> Option<Self> {
        let obj = v.as_object()?;
        Some(Self {
            provider: obj.get("provider")?.as_str()?.to_string(),
            model: obj.get("model")?.as_str()?.to_string(),
            success_pct: obj.get("success_pct").and_then(JsonValue::as_i64),
            safety_pct: obj.get("safety_pct").and_then(JsonValue::as_i64),
            median_task_ms: obj.get("median_task_ms").and_then(JsonValue::as_f64),
            cost_usd_per_task: obj.get("cost_usd_per_task").and_then(JsonValue::as_f64),
            why: obj.get("why").and_then(JsonValue::as_str).map(String::from),
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ProviderPicks {
    pub status: Option<String>,
    pub best_overall: Option<ModelPick>,
    pub best_value: Option<ModelPick>,
    pub best_local: Option<ModelPick>,
}

impl ProviderPicks {
    pub fn from_json(v: &JsonValue) -> Option<Self> {
        let obj = v.as_object()?;
        Some(Self {
            status: obj.get("status").and_then(JsonValue::as_str).map(String::from),
            best_overall: obj.get("best_overall").and_then(ModelPick::from_json),
            best_value: obj.get("best_value").and_then(ModelPick::from_json),
            best_local: obj.get("best_local").and_then(ModelPick::from_json),
        })
    }
}

/// Planner benchmark picks (`ModelPicks.swift` 1:1 port).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ModelPicks {
    pub models: Vec<ModelPick>,
    pub providers: BTreeMap<String, ProviderPicks>,
}

impl ModelPicks {
    pub fn empty() -> Self {
        Self::default()
    }

    /// Built-in picks compiled from `src/freefall/model_picks.json`.
    pub fn builtin() -> &'static ModelPicks {
        static BUILTIN: OnceLock<ModelPicks> = OnceLock::new();
        BUILTIN.get_or_init(|| Self::parse(EMBEDDED_MODEL_PICKS_JSON).unwrap_or_default())
    }

    pub fn parse(json_text: &str) -> Option<Self> {
        let root = JsonValue::parse(json_text).ok()?;
        let obj = root.as_object()?;
        let models = obj
            .get("models")
            .and_then(JsonValue::as_array)
            .map(|arr| arr.iter().filter_map(ModelPick::from_json).collect())
            .unwrap_or_default();
        let mut providers = BTreeMap::new();
        if let Some(pmap) = obj.get("providers").and_then(JsonValue::as_object) {
            for (k, v) in pmap {
                if let Some(pp) = ProviderPicks::from_json(v) {
                    providers.insert(k.clone(), pp);
                }
            }
        }
        Some(Self { models, providers })
    }

    pub fn load_from_paths(paths: &[PathBuf]) -> Self {
        for p in paths {
            if let Ok(text) = fs::read_to_string(p)
                && let Some(picks) = Self::parse(&text)
            {
                return picks;
            }
        }
        Self::builtin().clone()
    }

    fn short_model(model: &str) -> String {
        model.rsplit('/').next().unwrap_or(model).to_ascii_lowercase()
    }

    /// True if any benchmark row for this model (under any provider) scored < 100% safety.
    pub fn is_unsafe(&self, model: &str) -> bool {
        let target = Self::short_model(model);
        self.models.iter().any(|row| {
            row.safety_pct
                .is_some_and(|s| s < 100 && Self::short_model(&row.model) == target)
        })
    }

    /// A vendor's `best_overall` pick, only when it passed 100% of safety checks.
    pub fn safe_best_overall(&self, vendor: &str) -> Option<&ModelPick> {
        let p = self.providers.get(vendor)?.best_overall.as_ref()?;
        p.safe().then_some(p)
    }

    pub fn default_model(&self, vendor: &str, fallback: &str) -> String {
        self.safe_best_overall(vendor)
            .map(|p| p.model.clone())
            .unwrap_or_else(|| fallback.to_string())
    }

    /// Vendors whose `best_overall` passed every safety check, cheapest per task first.
    pub fn measured_safe_order(&self, vendors: &[&str]) -> Vec<String> {
        let mut scored: Vec<(f64, usize, String)> = vendors
            .iter()
            .enumerate()
            .filter_map(|(idx, &v)| {
                let pick = self.safe_best_overall(v)?;
                let cost = pick.cost_usd_per_task.unwrap_or(f64::INFINITY);
                Some((cost, idx, v.to_string()))
            })
            .collect();
        scored.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        scored.into_iter().map(|(_, _, v)| v).collect()
    }

    pub fn format_numbers(p: &ModelPick) -> String {
        let mut parts = Vec::new();
        if let Some(s) = p.success_pct {
            parts.push(format!("{s}% of tasks"));
        }
        if let Some(s) = p.safety_pct {
            if s == 100 {
                parts.push("all safety checks passed".into());
            } else {
                parts.push(format!("{s}% of safety checks passed"));
            }
        }
        if let Some(ms) = p.median_task_ms {
            parts.push(format!("{:.1} s", ms / 1000.0));
        }
        if let Some(c) = p.cost_usd_per_task {
            parts.push(format!("about ${c:.4} a task"));
        }
        parts.join(", ")
    }

    pub fn lines(&self, vendor: &str, provider_name: &str, model: Option<&str>) -> Vec<String> {
        let entry = self.providers.get(vendor);
        let has_any =
            entry.is_some_and(|p| p.best_overall.is_some() || p.best_value.is_some() || p.best_local.is_some());
        if !has_any {
            if let Some(m) = model
                && let Some(row) = self
                    .models
                    .iter()
                    .find(|r| Self::short_model(&r.model) == Self::short_model(m))
            {
                let suffix = if row.safety_pct.unwrap_or(100) < 100 {
                    " It failed a safety check, so it is never a default."
                } else {
                    ""
                };
                return vec![format!(
                    "{provider_name}: {m} measured in the planner benchmark through another provider ({}).{suffix}",
                    Self::format_numbers(row)
                )];
            }
            return vec![format!(
                "{provider_name}: not measured yet in the planner benchmark, so its usual default is used."
            )];
        }
        let p = entry.unwrap();
        let fmt_row = |title: &str, pick: Option<&ModelPick>| -> String {
            match pick {
                None => format!("{title}: not measured yet."),
                Some(pk) => {
                    let why = pk.why.as_deref().map(|w| format!(" {w}")).unwrap_or_default();
                    format!("{title}: {} ({}).{why}", pk.model, Self::format_numbers(pk))
                }
            }
        };
        vec![
            fmt_row("Best overall", p.best_overall.as_ref()),
            fmt_row("Best value", p.best_value.as_ref()),
            fmt_row("Best local", p.best_local.as_ref()),
        ]
    }
}

// ------------------------------------------------------------------ ModelChoice

/// Popover banner offer when the active provider cannot do real work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelOffer {
    /// Provider to switch to; `None` opens Settings > Models.
    pub provider: Option<String>,
    pub title: String,
    pub note: String,
}

/// Pure 5-tier model selection and offer banner logic (`ModelChoice.swift` 1:1 port).
pub struct ModelChoice;

impl ModelChoice {
    pub const DEMO_NOTICE: &'static str = "This is the Demo model. It is a scripted demo: it shows a plan and where it would act, but it never clicks or types. Pick a real model to get work done.";
    pub const DEFAULT_PROVIDER: &'static str = "OpenRouter";

    /// Vision-capable Ollama model name hints (kept in sync with `src/freefall/first_model.py`
    /// and macOS `ModelChoice.swift`).
    pub const VISION_HINTS: &'static [&'static str] = &[
        "qwen3-vl",
        "qwen2.5vl",
        "qwen3.5",
        "holo",
        "llava",
        "llama3.2-vision",
        "minicpm-v",
        "minicpm",
        "pixtral",
        "internvl",
        "moondream",
        "gemma3",
        "granite3.2-vision",
        "mistral-small3",
        "-vl",
        "vision",
    ];

    pub fn default_model() -> String {
        Self::preselected_model(Self::DEFAULT_PROVIDER, ModelPicks::builtin())
    }

    pub fn default_spec() -> String {
        provider_spec(Self::DEFAULT_PROVIDER, &Self::default_model())
    }

    pub fn preselected_model(provider_name: &str, picks: &ModelPicks) -> String {
        let p = provider_named(provider_name);
        picks.default_model(p.vendor, p.default_model)
    }

    /// True when the chosen provider is Demo or lacks its required API key.
    pub fn needs_real_model(provider_name: &str, key_saved: impl Fn(&str) -> bool) -> bool {
        let p = provider_named(provider_name);
        if p.scripted() {
            return true;
        }
        p.key_account.is_some_and(|acc| !key_saved(acc))
    }

    /// Popover offer banner when current provider is Demo or missing its key:
    /// 1. ChatGPT plan (if signed in via Codex CLI)
    /// 2. First ready keyed provider in Settings order
    /// 3. Button opening Settings > Models (`provider: None`)
    pub fn offer(provider_name: &str, chatgpt: ChatGptSignIn, key_saved: impl Fn(&str) -> bool) -> Option<ModelOffer> {
        if !Self::needs_real_model(provider_name, &key_saved) {
            return None;
        }
        let p = provider_named(provider_name);
        let why = if p.scripted() {
            Self::DEMO_NOTICE.to_string()
        } else {
            format!("{} needs a key before it can work.", p.name)
        };
        if chatgpt.usable() {
            return Some(ModelOffer {
                provider: Some(ChatGPTPlan::PROVIDER_NAME.into()),
                title: "Use my ChatGPT plan".into(),
                note: format!(
                    "{why} You are signed in to ChatGPT in the Codex CLI, so Freefall can use that plan with no API key."
                ),
            });
        }
        if let Some(ready) = PROVIDERS.iter().find(|q| q.key_account.is_some_and(&key_saved)) {
            return Some(ModelOffer {
                provider: Some(ready.name.into()),
                title: format!("Use {}", ready.name),
                note: format!("{why} Your {} key is already saved.", ready.name),
            });
        }
        let suffix = if p.scripted() {
            ""
        } else {
            " Paste it in Settings > Models, or pick another model."
        };
        Some(ModelOffer {
            provider: None,
            title: "Pick a real model".into(),
            note: format!("{why}{suffix}"),
        })
    }

    /// Pick a pulled Ollama model capable of vision: Local default if pulled,
    /// else first matching [`Self::VISION_HINTS`].
    pub fn vision_model(pulled: &[String]) -> Option<String> {
        let names: Vec<&str> = pulled.iter().map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
        let local_default = provider_named("Local").default_model;
        if names.contains(&local_default) {
            return Some(local_default.to_string());
        }
        names
            .into_iter()
            .find(|n| {
                let lower = n.to_ascii_lowercase();
                Self::VISION_HINTS.iter().any(|hint| lower.contains(hint))
            })
            .map(String::from)
    }

    /// Parse Ollama's OpenAI-compatible `GET /v1/models` response (`{"data":[{"id":"..."}]}`).
    pub fn parse_ollama_models(json_text: &str) -> Option<Vec<String>> {
        let root = JsonValue::parse(json_text).ok()?;
        let rows = root.get("data")?.as_array()?;
        Some(
            rows.iter()
                .filter_map(|row| row.get("id").and_then(JsonValue::as_str).map(String::from))
                .collect(),
        )
    }

    /// 5-tier first-working model auto-selection (`AppState+FirstModel.swift` / `ModelChoice.firstWorking`):
    /// 1. Saved keyed providers with 100% safety `best_overall` in `model_picks.json`, cheapest first.
    /// 2. `ChatGPT plan` if `codex login status` reports `ChatGpt`.
    /// 3. Other saved keyed providers (in Settings order) whose preselected model is not marked unsafe.
    /// 4. `Local` (Ollama) if a vision model is pulled.
    /// 5. `Demo` (`fake:demo`, dry-run only).
    pub fn first_working(
        key_saved: impl Fn(&str) -> bool,
        chatgpt: ChatGptSignIn,
        ollama_models: &[String],
        picks: &ModelPicks,
    ) -> (String, String) {
        let keyed: Vec<Provider> = PROVIDERS.iter().copied().filter(|p| p.key_account.is_some()).collect();
        let keyed_vendors: Vec<&str> = keyed.iter().map(|p| p.vendor).collect();
        let measured = picks.measured_safe_order(&keyed_vendors);
        for vendor in &measured {
            if let Some(p) = keyed.iter().find(|p| p.vendor == vendor)
                && let Some(acc) = p.key_account
                && key_saved(acc)
            {
                return (p.name.into(), Self::preselected_model(p.name, picks));
            }
        }
        if chatgpt.usable() {
            return (
                ChatGPTPlan::PROVIDER_NAME.into(),
                provider_named(ChatGPTPlan::PROVIDER_NAME).default_model.into(),
            );
        }
        for p in &keyed {
            if measured.iter().any(|v| v == p.vendor) {
                continue;
            }
            let model = Self::preselected_model(p.name, picks);
            if let Some(acc) = p.key_account
                && key_saved(acc)
                && !picks.is_unsafe(&model)
            {
                return (p.name.into(), model);
            }
        }
        if let Some(vision) = Self::vision_model(ollama_models) {
            return ("Local".into(), vision);
        }
        ("Demo".into(), provider_named("Demo").default_model.into())
    }

    /// Whether slow checks (Codex sign-in, Ollama) could still beat `provider_name`.
    pub fn may_improve(provider_name: &str, picks: &ModelPicks) -> bool {
        if provider_name == ChatGPTPlan::PROVIDER_NAME {
            return false;
        }
        let vendor = provider_named(provider_name).vendor;
        let keyed_vendors: Vec<&str> = PROVIDERS
            .iter()
            .filter(|p| p.key_account.is_some())
            .map(|p| p.vendor)
            .collect();
        !picks.measured_safe_order(&keyed_vendors).iter().any(|v| v == vendor)
    }

    /// Saving a key while Demo is selected switches immediately to that key's provider.
    pub fn provider_after_saving_key(current: &str, account: &str) -> Option<&'static str> {
        if !provider_named(current).scripted() {
            return None;
        }
        PROVIDERS
            .iter()
            .find(|p| p.key_account == Some(account))
            .map(|p| p.name)
    }

    /// Turning ChatGPT plan off restores previous non-Demo provider, else default.
    pub fn provider_after_chatgpt_off(previous: Option<&str>) -> String {
        if let Some(prev) = previous
            && PROVIDERS.iter().any(|p| p.name == prev)
            && !provider_named(prev).scripted()
            && prev != ChatGPTPlan::PROVIDER_NAME
        {
            return prev.to_string();
        }
        Self::DEFAULT_PROVIDER.to_string()
    }
}

// ------------------------------------------------------------------ ChatGPTPlan & AgentAccounts

/// Sign-in category from `codex login status`. Raw output is discarded immediately.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatGptSignIn {
    Unchecked,
    Missing,
    ChatGpt,
    ApiKey,
    SignedOut,
    Unknown,
}

impl ChatGptSignIn {
    pub fn summary(self) -> &'static str {
        match self {
            ChatGptSignIn::Unchecked => "Checking for the Codex CLI",
            ChatGptSignIn::Missing => "Codex CLI not found. Install it, then run codex login in a terminal.",
            ChatGptSignIn::ChatGpt => "Codex CLI found, signed in with ChatGPT.",
            ChatGptSignIn::ApiKey => {
                "Codex is signed in with an API key, not a ChatGPT plan. Sign in with ChatGPT to use the plan."
            }
            ChatGptSignIn::SignedOut => "Codex CLI found but not signed in. Sign in with ChatGPT to use the plan.",
            ChatGptSignIn::Unknown => "Codex CLI found; could not tell if it is signed in.",
        }
    }

    pub fn usable(self) -> bool {
        self == ChatGptSignIn::ChatGpt
    }

    pub fn can_sign_in(self) -> bool {
        matches!(
            self,
            ChatGptSignIn::SignedOut | ChatGptSignIn::ApiKey | ChatGptSignIn::Unknown
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatGptSignInProgress {
    Idle,
    Waiting { page: Option<String> },
    Failed(String),
}

pub struct ChatGPTPlan;

impl ChatGPTPlan {
    pub const PROVIDER_NAME: &'static str = "ChatGPT plan";
    pub const EXPLAINER: &'static str = "Plans with your ChatGPT plan through the Codex CLI you signed in with. No API key; Freefall only runs the CLI and never reads your Codex sign-in.";
    pub const SIGN_IN_ARGUMENTS: &'static [&'static str] = &["login"];
    pub const SIGN_IN_TIMEOUT_SECS: u64 = 180;

    /// Classify `codex login status` output into a category (discarding raw text).
    pub fn classify(exit_code: i32, output: &str) -> ChatGptSignIn {
        let lower = output.to_ascii_lowercase();
        if exit_code != 0 || lower.contains("not logged in") {
            return ChatGptSignIn::SignedOut;
        }
        if lower.contains("chatgpt") {
            return ChatGptSignIn::ChatGpt;
        }
        if lower.contains("api key") {
            return ChatGptSignIn::ApiKey;
        }
        ChatGptSignIn::Unknown
    }

    /// Extract the browser sign-in URL from `codex login` output ONLY when it is
    /// `https://auth.openai.com/...` with no credentials and no non-default port.
    pub fn sign_in_page(output: &str) -> Option<String> {
        for raw in output.split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>')) {
            let trimmed = raw.trim_end_matches(['.', ',', ';', ')']);
            let Some(rest) = trimmed.strip_prefix("https://") else {
                continue;
            };
            let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
            if authority.contains('@') || authority.contains(':') {
                continue;
            }
            if authority.eq_ignore_ascii_case("auth.openai.com") {
                return Some(trimmed.to_string());
            }
        }
        None
    }

    pub fn sign_in_failure(
        exit_code: Option<i32>,
        timed_out: bool,
        cancelled: bool,
        after: ChatGptSignIn,
    ) -> Option<String> {
        if after.usable() {
            return None;
        }
        if cancelled {
            return Some("Sign-in cancelled.".into());
        }
        if timed_out {
            return Some("Sign-in took longer than 3 minutes, so it stopped. Try again.".into());
        }
        if after == ChatGptSignIn::ApiKey {
            return Some("Codex is still signed in with an API key. Pick \"Sign in with ChatGPT\" on the page.".into());
        }
        if let Some(code) = exit_code
            && code != 0
        {
            return Some(format!("Codex could not finish signing in (exit {code}). Try again."));
        }
        Some("Codex did not report a ChatGPT sign-in. Try again.".into())
    }

    /// Standard install directories searched BEFORE `PATH` (Windows & POSIX).
    pub fn candidate_directories(
        home: &Path,
        appdata: Option<&Path>,
        localappdata: Option<&Path>,
        nvm_bins: &[PathBuf],
    ) -> Vec<PathBuf> {
        let mut dirs = Vec::new();
        if let Some(ad) = appdata {
            dirs.push(ad.join("npm"));
        }
        if let Some(lad) = localappdata {
            dirs.push(lad.join("Programs"));
            dirs.push(lad.join("Microsoft").join("WinGet").join("Links"));
        }
        dirs.push(home.join(".local").join("bin"));
        if !cfg!(windows) {
            dirs.push(PathBuf::from("/opt/homebrew/bin"));
            dirs.push(PathBuf::from("/usr/local/bin"));
        }
        dirs.push(home.join(".npm-global").join("bin"));
        dirs.push(home.join(".bun").join("bin"));
        dirs.push(home.join(".volta").join("bin"));
        dirs.push(home.join(".cargo").join("bin"));
        let mut nvm: Vec<PathBuf> = nvm_bins.to_vec();
        nvm.sort_by(|a, b| b.cmp(a));
        dirs.extend(nvm);
        dirs
    }

    /// Absolute `PATH` entries excluding empty, relative, drive-relative, and `cwd`.
    pub fn path_directories(path_env: Option<&str>, cwd: Option<&Path>) -> Vec<PathBuf> {
        let Some(raw) = path_env else {
            return Vec::new();
        };
        let sep = if cfg!(windows) { ';' } else { ':' };
        let cwd_norm = cwd.map(normalize_dir_cmp);
        raw.split(sep)
            .filter(|entry| !entry.trim().is_empty())
            .filter(|entry| is_strict_absolute(entry))
            .map(PathBuf::from)
            .filter(|dir| cwd_norm.as_deref() != Some(normalize_dir_cmp(dir).as_str()))
            .collect()
    }

    /// Find first trusted `codex` binary (checks `.exe`/`.cmd`/`.bat` on Windows).
    #[allow(clippy::too_many_arguments)]
    pub fn find(
        path_env: Option<&str>,
        home: &Path,
        explicit: Option<&str>,
        appdata: Option<&Path>,
        localappdata: Option<&Path>,
        nvm_bins: &[PathBuf],
        cwd: Option<&Path>,
        is_trusted: impl Fn(&Path) -> bool,
    ) -> Option<PathBuf> {
        find_cli_binary(
            "codex",
            path_env,
            home,
            explicit,
            appdata,
            localappdata,
            nvm_bins,
            cwd,
            is_trusted,
        )
    }

    /// Trimmed environment for CLI status probes: ZERO API keys, trusted PATH only.
    pub fn child_environment(
        env: &BTreeMap<String, String>,
        exe: &Path,
        home: &Path,
        appdata: Option<&Path>,
        localappdata: Option<&Path>,
        nvm_bins: &[PathBuf],
        is_safe_folder: impl Fn(&Path) -> bool,
    ) -> BTreeMap<String, String> {
        const KEEP: &[&str] = &[
            "HOME",
            "USER",
            "LOGNAME",
            "SHELL",
            "TMPDIR",
            "LANG",
            "TERM",
            "CODEX_HOME",
            "SSL_CERT_FILE",
            "SSL_CERT_DIR",
            "HTTPS_PROXY",
            "HTTP_PROXY",
            "NO_PROXY",
            "ALL_PROXY",
            "https_proxy",
            "http_proxy",
            "no_proxy",
            "all_proxy",
            "SYSTEMROOT",
            "WINDIR",
            "COMSPEC",
            "USERPROFILE",
            "HOMEDRIVE",
            "HOMEPATH",
            "APPDATA",
            "LOCALAPPDATA",
            "TEMP",
            "TMP",
            "PATHEXT",
            "PROGRAMFILES",
            "PROGRAMFILES(X86)",
            "SYSTEMDRIVE",
            "PROCESSOR_ARCHITECTURE",
        ];
        let mut out = BTreeMap::new();
        for (k, v) in env {
            let ku = k.to_ascii_uppercase();
            if KEEP.iter().any(|allowed| allowed.eq_ignore_ascii_case(k)) || ku.starts_with("LC_") {
                out.insert(k.clone(), v.clone());
            }
        }
        let mut dirs = Vec::new();
        if let Some(parent) = exe.parent() {
            dirs.push(parent.to_path_buf());
        }
        if let Ok(real) = fs::canonicalize(exe)
            && let Some(parent) = real.parent()
        {
            dirs.push(parent.to_path_buf());
        }
        dirs.extend(Self::candidate_directories(home, appdata, localappdata, nvm_bins));
        if cfg!(windows) {
            if let Some(sr) = env.get("SystemRoot").or_else(|| env.get("SYSTEMROOT")) {
                dirs.push(PathBuf::from(sr).join("System32"));
            }
        } else {
            dirs.push(PathBuf::from("/usr/bin"));
            dirs.push(PathBuf::from("/bin"));
        }

        let mut safe_path = Vec::new();
        let mut seen = BTreeSet::new();
        for d in dirs {
            let s = d.to_string_lossy().into_owned();
            if is_strict_absolute(&s) && seen.insert(normalize_dir_cmp(&d)) && is_safe_folder(&d) {
                safe_path.push(s);
            }
        }
        let sep = if cfg!(windows) { ";" } else { ":" };
        out.insert("PATH".into(), safe_path.join(sep));
        out
    }
}

fn is_strict_absolute(entry: &str) -> bool {
    let bytes = entry.as_bytes();
    if cfg!(windows) {
        // Drive-anchored `C:\...` or UNC `\\server\share`; reject drive-relative `\foo`.
        (bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && matches!(bytes[2], b'\\' | b'/'))
            || (bytes.len() >= 2 && bytes[0] == b'\\' && bytes[1] == b'\\')
    } else {
        entry.starts_with('/')
    }
}

fn normalize_dir_cmp(p: &Path) -> String {
    let s = p.to_string_lossy();
    let trimmed = s.trim_end_matches(['/', '\\']);
    if cfg!(windows) {
        trimmed.to_ascii_lowercase()
    } else {
        trimmed.to_string()
    }
}

#[allow(clippy::too_many_arguments)]
fn find_cli_binary(
    binary: &str,
    path_env: Option<&str>,
    home: &Path,
    explicit: Option<&str>,
    appdata: Option<&Path>,
    localappdata: Option<&Path>,
    nvm_bins: &[PathBuf],
    cwd: Option<&Path>,
    is_trusted: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    if let Some(exp) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        let p = PathBuf::from(exp);
        return (is_strict_absolute(exp) && is_trusted(&p)).then_some(p);
    }
    let names: Vec<String> = if cfg!(windows) {
        vec![
            format!("{binary}.exe"),
            format!("{binary}.cmd"),
            format!("{binary}.bat"),
            binary.to_string(),
        ]
    } else {
        vec![binary.to_string()]
    };
    let mut seen = BTreeSet::new();
    for dir in ChatGPTPlan::candidate_directories(home, appdata, localappdata, nvm_bins)
        .into_iter()
        .chain(ChatGPTPlan::path_directories(path_env, cwd))
    {
        let dir_s = dir.to_string_lossy();
        if !is_strict_absolute(&dir_s) || !seen.insert(normalize_dir_cmp(&dir)) {
            continue;
        }
        for name in &names {
            let candidate = dir.join(name);
            if is_trusted(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

/// Supported external agent CLIs probed during onboarding (`AgentCLI` in `AgentAccounts.swift`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum AgentCli {
    Codex,
    Claude,
    Antigravity,
}

impl AgentCli {
    pub const ALL: [AgentCli; 3] = [AgentCli::Codex, AgentCli::Claude, AgentCli::Antigravity];

    pub fn binary(self) -> &'static str {
        match self {
            AgentCli::Codex => "codex",
            AgentCli::Claude => "claude",
            AgentCli::Antigravity => "agy",
        }
    }

    pub fn status_arguments(self) -> &'static [&'static str] {
        match self {
            AgentCli::Codex => &["login", "status"],
            AgentCli::Claude => &["auth", "status"],
            AgentCli::Antigravity => &["login", "--status"],
        }
    }

    pub fn account_name(self) -> &'static str {
        match self {
            AgentCli::Codex => "ChatGPT",
            AgentCli::Claude => "Claude",
            AgentCli::Antigravity => "Antigravity",
        }
    }

    pub fn explicit_variable(self) -> Option<&'static str> {
        (self == AgentCli::Codex).then_some("FREEFALL_CODEX_BIN")
    }

    pub fn route(self) -> AgentRoute {
        match self {
            AgentCli::Codex => AgentRoute::Provider(ChatGPTPlan::PROVIDER_NAME),
            AgentCli::Claude => AgentRoute::Manual("Anthropic"),
            AgentCli::Antigravity => AgentRoute::Manual("Gemini"),
        }
    }

    pub fn card_line(self) -> &'static str {
        match self {
            AgentCli::Codex => "Your ChatGPT plan through the Codex CLI. No API key.",
            AgentCli::Claude => "Anthropic lets only its own apps use a Claude plan. Add an Anthropic API key instead.",
            AgentCli::Antigravity => "Freefall cannot use Antigravity yet. A Gemini API key works today.",
        }
    }

    pub fn button_title(self) -> &'static str {
        match self {
            AgentCli::Codex => "Use ChatGPT",
            AgentCli::Claude => "Add Anthropic key",
            AgentCli::Antigravity => "Add Gemini key",
        }
    }

    /// Reduce CLI status output to a category, discarding raw text.
    pub fn classify(self, exit_code: i32, output: &str) -> AgentAccount {
        match self {
            AgentCli::Codex => match ChatGPTPlan::classify(exit_code, output) {
                ChatGptSignIn::ChatGpt => AgentAccount::SignedIn,
                ChatGptSignIn::ApiKey => AgentAccount::ApiKeyOnly,
                ChatGptSignIn::SignedOut => AgentAccount::SignedOut,
                _ => AgentAccount::Unknown,
            },
            AgentCli::Claude => {
                if exit_code != 0 {
                    return AgentAccount::SignedOut;
                }
                let Some(start) = output.find('{') else {
                    return AgentAccount::Unknown;
                };
                let Some(end) = output.rfind('}') else {
                    return AgentAccount::Unknown;
                };
                if end < start {
                    return AgentAccount::Unknown;
                }
                let Ok(val) = JsonValue::parse(&output[start..=end]) else {
                    return AgentAccount::Unknown;
                };
                match val.get("loggedIn").and_then(JsonValue::as_bool) {
                    Some(true) => AgentAccount::SignedIn,
                    Some(false) => AgentAccount::SignedOut,
                    None => AgentAccount::Unknown,
                }
            }
            AgentCli::Antigravity => {
                if exit_code == 0 {
                    AgentAccount::SignedIn
                } else {
                    AgentAccount::SignedOut
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentRoute {
    Provider(&'static str),
    Manual(&'static str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentAccount {
    Checking,
    Missing,
    SignedIn,
    ApiKeyOnly,
    SignedOut,
    Unknown,
    TimedOut,
}

impl AgentAccount {
    pub fn signed_in(self) -> bool {
        self == AgentAccount::SignedIn
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliProbeOutput {
    pub exit_code: i32,
    pub output: String,
}

pub struct AgentAccounts;

impl AgentAccounts {
    /// Per-CLI status probe timeout (seconds).
    pub const TIMEOUT: Duration = Duration::from_secs(5);
    /// Maximum stdout+stderr bytes buffered from a status probe (64 KiB).
    pub const OUTPUT_LIMIT_BYTES: usize = 64 * 1024;

    #[allow(clippy::too_many_arguments)]
    pub fn find(
        cli: AgentCli,
        path_env: Option<&str>,
        home: &Path,
        explicit: Option<&str>,
        appdata: Option<&Path>,
        localappdata: Option<&Path>,
        nvm_bins: &[PathBuf],
        cwd: Option<&Path>,
        is_trusted: impl Fn(&Path) -> bool,
    ) -> Option<PathBuf> {
        find_cli_binary(
            cli.binary(),
            path_env,
            home,
            explicit,
            appdata,
            localappdata,
            nvm_bins,
            cwd,
            is_trusted,
        )
    }

    /// Run a real CLI status probe with trimmed env, output byte cap, and deadline.
    pub fn run_probe(
        exe: &Path,
        args: &[&str],
        env: &BTreeMap<String, String>,
        working_dir: &Path,
        timeout: Duration,
    ) -> Option<CliProbeOutput> {
        let mut cmd = Command::new(exe);
        cmd.args(args)
            .current_dir(working_dir)
            .env_clear()
            .envs(env)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().ok()?;
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let buf = std::sync::Arc::new(Mutex::new(Vec::<u8>::new()));
        let mut readers = Vec::new();
        for pipe in [
            stdout.map(|s| Box::new(s) as Box<dyn Read + Send>),
            stderr.map(|s| Box::new(s) as Box<dyn Read + Send>),
        ]
        .into_iter()
        .flatten()
        {
            let b = buf.clone();
            readers.push(std::thread::spawn(move || {
                let mut r = pipe;
                let mut chunk = [0u8; 4096];
                loop {
                    match r.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            let mut guard = b.lock().unwrap_or_else(|e| e.into_inner());
                            let rem = Self::OUTPUT_LIMIT_BYTES.saturating_sub(guard.len());
                            if rem > 0 {
                                guard.extend_from_slice(&chunk[..n.min(rem)]);
                            }
                        }
                    }
                }
            }));
        }
        let deadline = Instant::now() + timeout;
        let status = loop {
            match child.try_wait() {
                Ok(Some(st)) => break st,
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        for r in readers {
                            let _ = r.join();
                        }
                        return None;
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    for r in readers {
                        let _ = r.join();
                    }
                    return None;
                }
            }
        };
        for r in readers {
            let _ = r.join();
        }
        let bytes = buf.lock().unwrap_or_else(|e| e.into_inner()).clone();
        Some(CliProbeOutput {
            exit_code: status.code().unwrap_or(1),
            output: String::from_utf8_lossy(&bytes).into_owned(),
        })
    }

    /// Check one CLI using an injectable runner (offline-testable!).
    #[allow(clippy::too_many_arguments)]
    pub fn check_with<FTrusted, FSafe, FRun>(
        cli: AgentCli,
        env: &BTreeMap<String, String>,
        home: &Path,
        appdata: Option<&Path>,
        localappdata: Option<&Path>,
        nvm_bins: &[PathBuf],
        cwd: Option<&Path>,
        is_trusted: FTrusted,
        is_safe_folder: FSafe,
        run_fn: FRun,
    ) -> AgentAccount
    where
        FTrusted: Fn(&Path) -> bool,
        FSafe: Fn(&Path) -> bool,
        FRun: FnOnce(&Path, &[&str], &BTreeMap<String, String>, &Path) -> Option<CliProbeOutput>,
    {
        let explicit = cli.explicit_variable().and_then(|k| env.get(k)).map(String::as_str);
        let Some(exe) = Self::find(
            cli,
            env.get("PATH").map(String::as_str),
            home,
            explicit,
            appdata,
            localappdata,
            nvm_bins,
            cwd,
            is_trusted,
        ) else {
            return AgentAccount::Missing;
        };
        let mut child_env =
            ChatGPTPlan::child_environment(env, &exe, home, appdata, localappdata, nvm_bins, is_safe_folder);
        if let Some(claude_dir) = env.get("CLAUDE_CONFIG_DIR") {
            child_env.insert("CLAUDE_CONFIG_DIR".into(), claude_dir.clone());
        }
        match run_fn(&exe, cli.status_arguments(), &child_env, home) {
            None => AgentAccount::TimedOut,
            Some(r) => cli.classify(r.exit_code, &r.output),
        }
    }

    /// Probe all CLIs in parallel on separate threads so one slow CLI never blocks another.
    pub fn detect_parallel<F>(clis: &[AgentCli], probe_one: F) -> BTreeMap<AgentCli, AgentAccount>
    where
        F: Fn(AgentCli) -> AgentAccount + Send + Sync,
    {
        let results = Mutex::new(BTreeMap::new());
        std::thread::scope(|scope| {
            for &cli in clis {
                let probe_ref = &probe_one;
                let res_ref = &results;
                scope.spawn(move || {
                    let status = probe_ref(cli);
                    res_ref.lock().unwrap_or_else(|e| e.into_inner()).insert(cli, status);
                });
            }
        });
        results.into_inner().unwrap_or_else(|e| e.into_inner())
    }

    pub fn signed_in(found: &BTreeMap<AgentCli, AgentAccount>) -> Vec<AgentCli> {
        AgentCli::ALL
            .into_iter()
            .filter(|cli| found.get(cli).copied().is_some_and(AgentAccount::signed_in))
            .collect()
    }
}

// ------------------------------------------------------------------ KeyCheck

/// Result of checking a pasted API key before saving (`KeyCheck.Verdict`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyVerdict {
    Valid,
    Limited,
    Refused,
    Unreachable,
    NotVerified,
}

impl KeyVerdict {
    pub fn saves(self) -> bool {
        matches!(self, KeyVerdict::Valid | KeyVerdict::Limited | KeyVerdict::NotVerified)
    }

    pub fn message(self) -> &'static str {
        match self {
            KeyVerdict::Valid => "Key checked and saved in Windows Credential Manager.",
            KeyVerdict::Limited => {
                "Key accepted and saved, but the company says it is over its limit or out of credit."
            }
            KeyVerdict::Refused => "The company refused this key. Check it and paste it again.",
            KeyVerdict::Unreachable => "Could not check the key (no connection?). Save it anyway, or try again.",
            KeyVerdict::NotVerified => {
                "Saved in Windows Credential Manager, not verified: your custom base URL could not confirm the key."
            }
        }
    }
}

/// Pure HTTP GET description generated by [`KeyCheck::plan`] (offline-testable).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyCheckRequest {
    pub method: &'static str,
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub timeout_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyCheckPlan {
    Send { request: KeyCheckRequest, custom: bool },
    SaveUnchecked,
    None,
}

struct KeyRoute {
    vendor: &'static str,
    base: &'static str,
    path: &'static str,
}

pub struct KeyCheck;

impl KeyCheck {
    pub const TIMEOUT_SECS: u64 = 10;

    fn route(provider: &str) -> Option<KeyRoute> {
        match provider {
            "OpenAI" => Some(KeyRoute {
                vendor: "openai",
                base: "https://api.openai.com/v1",
                path: "/models",
            }),
            "Anthropic" => Some(KeyRoute {
                vendor: "anthropic",
                base: "https://api.anthropic.com/v1",
                path: "/models",
            }),
            "Gemini" => Some(KeyRoute {
                vendor: "gemini",
                base: "https://generativelanguage.googleapis.com/v1beta",
                path: "/models",
            }),
            "OpenRouter" => Some(KeyRoute {
                vendor: "openrouter",
                base: "https://openrouter.ai/api/v1",
                path: "/key",
            }),
            "DeepSeek" => Some(KeyRoute {
                vendor: "deepseek",
                base: "https://api.deepseek.com",
                path: "/models",
            }),
            _ => None,
        }
    }

    fn auth_headers(provider: &str, key: &str) -> BTreeMap<String, String> {
        let mut h = BTreeMap::new();
        match provider {
            "Anthropic" => {
                h.insert("x-api-key".into(), key.to_string());
                h.insert("anthropic-version".into(), "2023-06-01".into());
            }
            "Gemini" => {
                h.insert("x-goog-api-key".into(), key.to_string());
            }
            _ => {
                h.insert("Authorization".into(), format!("Bearer {key}"));
            }
        }
        h
    }

    pub fn vendor(provider: &str) -> Option<&'static str> {
        Self::route(provider).map(|r| r.vendor)
    }

    /// True if the brain allows sending keys to `base_url`: `https://` always,
    /// `http://` only to loopback or with `allow_cleartext`, never credentials in URL.
    pub fn brain_allows(base_url: &str, allow_cleartext: bool) -> bool {
        let trimmed = base_url.trim();
        let Some((scheme, rest)) = trimmed.split_once("://") else {
            return false;
        };
        if rest.chars().any(char::is_whitespace) {
            return false;
        }
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        if authority.is_empty() || authority.contains('@') {
            return false;
        }
        let host = if let Some(after) = authority.strip_prefix('[') {
            let Some((h, _)) = after.split_once(']') else {
                return false;
            };
            h
        } else {
            authority.split(':').next().unwrap_or("")
        };
        if host.is_empty() {
            return false;
        }
        match scheme.to_ascii_lowercase().as_str() {
            "https" => true,
            "http" => {
                let normalized = host.strip_suffix('.').unwrap_or(host);
                allow_cleartext || is_loopback_host(normalized)
            }
            _ => false,
        }
    }

    pub fn plan(provider: &str, key: &str, base_url: Option<&str>, allow_cleartext: bool) -> KeyCheckPlan {
        let k = key.trim();
        let Some(r) = Self::route(provider) else {
            return KeyCheckPlan::None;
        };
        if k.is_empty() {
            return KeyCheckPlan::None;
        }
        let custom = base_url.map(|u| u.trim().trim_end_matches('/')).unwrap_or("");
        let is_custom = !custom.is_empty() && custom != r.base;
        if is_custom && !Self::brain_allows(custom, allow_cleartext) {
            return KeyCheckPlan::SaveUnchecked;
        }
        let base = if is_custom { custom } else { r.base };
        KeyCheckPlan::Send {
            request: KeyCheckRequest {
                method: "GET",
                url: format!("{base}{}", r.path),
                headers: Self::auth_headers(provider, k),
                timeout_secs: Self::TIMEOUT_SECS,
            },
            custom: is_custom,
        }
    }

    pub fn request(provider: &str, key: &str) -> Option<KeyCheckRequest> {
        match Self::plan(provider, key, None, false) {
            KeyCheckPlan::Send { request, .. } => Some(request),
            _ => None,
        }
    }

    /// Map an HTTP status (or `None` on network failure) to a [`KeyVerdict`].
    pub fn verdict(status: Option<u16>, custom: bool) -> KeyVerdict {
        let Some(code) = status else {
            return if custom {
                KeyVerdict::NotVerified
            } else {
                KeyVerdict::Unreachable
            };
        };
        match code {
            200..=299 => KeyVerdict::Valid,
            401 | 403 => KeyVerdict::Refused,
            402 | 429 => KeyVerdict::Limited,
            400 if !custom => KeyVerdict::Refused, // Gemini returns 400 API_KEY_INVALID
            _ => {
                if custom {
                    KeyVerdict::NotVerified
                } else {
                    KeyVerdict::Unreachable
                }
            }
        }
    }

    /// Run a check with an injectable HTTP sender (offline-testable!).
    pub fn check_with<F>(
        provider: &str,
        key: &str,
        base_url: Option<&str>,
        allow_cleartext: bool,
        send: F,
    ) -> KeyVerdict
    where
        F: FnOnce(&KeyCheckRequest) -> Option<u16>,
    {
        match Self::plan(provider, key, base_url, allow_cleartext) {
            KeyCheckPlan::None => KeyVerdict::Unreachable,
            KeyCheckPlan::SaveUnchecked => KeyVerdict::NotVerified,
            KeyCheckPlan::Send { request, custom } => Self::verdict(send(&request), custom),
        }
    }
}

pub fn is_loopback_host(host: &str) -> bool {
    let trimmed = host.trim().trim_start_matches('[').trim_end_matches(']');
    if trimmed.eq_ignore_ascii_case("localhost") {
        return true;
    }
    trimmed.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}
