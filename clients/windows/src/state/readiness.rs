//! `InputReadiness` and `%LOCALAPPDATA%\Freefall\readiness.json` schema v1 writer.
//!
//! 1:1 port of macOS `InputReadiness.swift` matching `src/freefall/app_status.py`
//! (`version: 1`, `checked_at`, `screen_recording`, `screen_frames_seen`,
//! `accessibility`, `microphone`, `model_key`, `provider`, `talk_shortcut_problem`,
//! `app_path`, `problems`), with Windows-accurate diagnostic wording.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::state::json::{JsonValue, default_local_app_data_dir, format_iso8601_utc, write_atomic_private};

pub const READINESS_SCHEMA_VERSION: i64 = 1;
/// How recent a real screen frame must be to prove screen capture works (seconds).
pub const FRAMES_SEEN_WINDOW_SECS: f64 = 5.0;
pub const WINDOWS_MIC_SETTINGS_URI: &str = "ms-settings:privacy-microphone";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputKind {
    Typed,
    Spoken,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MicrophoneGrant {
    Allowed,
    NotAsked,
    Denied,
    Restricted,
}

impl MicrophoneGrant {
    pub fn as_str(self) -> &'static str {
        match self {
            MicrophoneGrant::Allowed => "allowed",
            MicrophoneGrant::NotAsked => "not-asked",
            MicrophoneGrant::Denied => "denied",
            MicrophoneGrant::Restricted => "restricted",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "allowed" => Some(MicrophoneGrant::Allowed),
            "not-asked" => Some(MicrophoneGrant::NotAsked),
            "denied" => Some(MicrophoneGrant::Denied),
            "restricted" => Some(MicrophoneGrant::Restricted),
            _ => None,
        }
    }
}

/// Current OS permission & capture readiness snapshot (read without prompting).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Permissions {
    pub screen_recording: bool,
    pub accessibility: bool,
    pub microphone: MicrophoneGrant,
    /// True if a real captured screen frame arrived within [`FRAMES_SEEN_WINDOW_SECS`].
    pub screen_frames_seen: bool,
}

impl Permissions {
    pub fn new(screen_recording: bool, accessibility: bool, microphone: MicrophoneGrant) -> Self {
        Self {
            screen_recording,
            accessibility,
            microphone,
            screen_frames_seen: false,
        }
    }

    pub fn with_frames_seen(mut self, seen: bool) -> Self {
        self.screen_frames_seen = seen;
        self
    }

    /// Screen capture works when preflight passes OR a real frame arrived recently.
    pub fn screen_recording_works(&self) -> bool {
        self.screen_recording || self.screen_frames_seen
    }
}

/// True when `last_frame_epoch_s` is within [`FRAMES_SEEN_WINDOW_SECS`] before `now_epoch_s`.
pub fn frames_seen(last_frame_epoch_s: Option<f64>, now_epoch_s: f64) -> bool {
    let Some(last) = last_frame_epoch_s else {
        return false;
    };
    let age = now_epoch_s - last;
    (0.0..=FRAMES_SEEN_WINDOW_SECS).contains(&age)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadinessProblem {
    /// Stable identifier also written into `readiness.json` `problems[]`.
    pub id: &'static str,
    /// Short line for the companion overlay (<= 40 chars).
    pub short: String,
    /// Plain Windows guidance for the answer card / Settings.
    pub full: String,
}

pub struct InputReadiness;

impl InputReadiness {
    pub fn screen_recording_problem() -> ReadinessProblem {
        ReadinessProblem {
            id: "screen-recording",
            short: "Screen capture unavailable".into(),
            full: "Freefall cannot capture the screen (Windows.Graphics.Capture unavailable or blocked). \
                   Make sure you are in an interactive Windows desktop session (not Session 0) and graphics drivers are up to date."
                .into(),
        }
    }

    pub fn accessibility_problem() -> ReadinessProblem {
        ReadinessProblem {
            id: "accessibility",
            short: "Accessibility or hooks unavailable".into(),
            full: "Freefall cannot inspect or control other apps (UI Automation or input hooks unavailable). \
                   Restart Freefall; to control elevated (Administrator) apps, run Freefall as administrator."
                .into(),
        }
    }

    pub fn microphone_problem(state: MicrophoneGrant) -> Option<ReadinessProblem> {
        match state {
            MicrophoneGrant::Allowed | MicrophoneGrant::NotAsked => None,
            MicrophoneGrant::Denied => Some(ReadinessProblem {
                id: "microphone",
                short: "Allow the microphone for Freefall".into(),
                full: "Freefall cannot hear you: microphone access is off in Windows. \
                       Open Settings > Privacy & security > Microphone and enable desktop app access, or type your request instead."
                    .into(),
            }),
            MicrophoneGrant::Restricted => Some(ReadinessProblem {
                id: "microphone",
                short: "The microphone is blocked here".into(),
                full: "Freefall cannot hear you: microphone access is restricted by Windows policy. \
                       Type your request instead."
                    .into(),
            }),
        }
    }

    pub fn problems(p: &Permissions, input: InputKind) -> Vec<ReadinessProblem> {
        let mut out = Vec::new();
        if input == InputKind::Spoken
            && let Some(mic) = Self::microphone_problem(p.microphone)
        {
            out.push(mic);
        }
        if !p.screen_recording_works() {
            out.push(Self::screen_recording_problem());
        }
        if !p.accessibility {
            out.push(Self::accessibility_problem());
        }
        out
    }

    pub fn blocking(p: &Permissions, input: InputKind) -> Option<ReadinessProblem> {
        Self::problems(p, input).into_iter().next()
    }
}

/// Schema v1 payload written to `%LOCALAPPDATA%\Freefall\readiness.json` and read
/// by `src/freefall/app_status.py` (`freefall doctor`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadinessStatus {
    pub version: i64,
    pub checked_at: String,
    pub app_path: String,
    pub screen_recording: bool,
    pub screen_frames_seen: bool,
    pub accessibility: bool,
    pub microphone: MicrophoneGrant,
    /// `"saved"`, `"missing"`, or `"not-needed"`.
    pub model_key: String,
    pub provider: String,
    pub talk_shortcut_problem: Option<String>,
    pub problems: Vec<String>,
}

impl ReadinessStatus {
    pub fn new(
        checked_at_epoch_s: f64,
        app_path: impl Into<String>,
        permissions: Permissions,
        provider: impl Into<String>,
        model_key: impl Into<String>,
        talk_shortcut_problem: Option<String>,
    ) -> Self {
        let model_key = model_key.into();
        let mut problems: Vec<String> = InputReadiness::problems(&permissions, InputKind::Spoken)
            .into_iter()
            .map(|p| p.id.to_string())
            .collect();
        if model_key == "missing" {
            problems.push("model-key".into());
        }
        if talk_shortcut_problem.is_some() {
            problems.push("talk-shortcut".into());
        }
        Self {
            version: READINESS_SCHEMA_VERSION,
            checked_at: format_iso8601_utc(checked_at_epoch_s),
            app_path: app_path.into(),
            screen_recording: permissions.screen_recording,
            screen_frames_seen: permissions.screen_frames_seen,
            accessibility: permissions.accessibility,
            microphone: permissions.microphone,
            model_key,
            provider: provider.into(),
            talk_shortcut_problem,
            problems,
        }
    }

    pub fn default_path() -> PathBuf {
        default_local_app_data_dir().join("readiness.json")
    }

    pub fn to_json(&self) -> JsonValue {
        let mut m = BTreeMap::new();
        m.insert("version".into(), JsonValue::Int(self.version));
        m.insert("checked_at".into(), JsonValue::String(self.checked_at.clone()));
        m.insert("app_path".into(), JsonValue::String(self.app_path.clone()));
        m.insert("screen_recording".into(), JsonValue::Bool(self.screen_recording));
        m.insert("screen_frames_seen".into(), JsonValue::Bool(self.screen_frames_seen));
        m.insert("accessibility".into(), JsonValue::Bool(self.accessibility));
        m.insert("microphone".into(), JsonValue::String(self.microphone.as_str().into()));
        m.insert("model_key".into(), JsonValue::String(self.model_key.clone()));
        m.insert("provider".into(), JsonValue::String(self.provider.clone()));
        if let Some(prob) = &self.talk_shortcut_problem {
            m.insert("talk_shortcut_problem".into(), JsonValue::String(prob.clone()));
        }
        m.insert(
            "problems".into(),
            JsonValue::Array(self.problems.iter().cloned().map(JsonValue::String).collect()),
        );
        JsonValue::Object(m)
    }

    pub fn from_json(v: &JsonValue) -> Option<Self> {
        let obj = v.as_object()?;
        let version = obj.get("version")?.as_i64()?;
        if version != READINESS_SCHEMA_VERSION {
            return None;
        }
        let checked_at = obj.get("checked_at")?.as_str()?.to_string();
        let app_path = obj
            .get("app_path")
            .and_then(JsonValue::as_str)
            .unwrap_or("")
            .to_string();
        let screen_recording = obj.get("screen_recording")?.as_bool()?;
        let screen_frames_seen = obj
            .get("screen_frames_seen")
            .and_then(JsonValue::as_bool)
            .unwrap_or(false);
        let accessibility = obj.get("accessibility")?.as_bool()?;
        let microphone = MicrophoneGrant::parse(obj.get("microphone")?.as_str()?)?;
        let model_key = obj
            .get("model_key")
            .and_then(JsonValue::as_str)
            .unwrap_or("not-needed")
            .to_string();
        let provider = obj
            .get("provider")
            .and_then(JsonValue::as_str)
            .unwrap_or("")
            .to_string();
        let talk_shortcut_problem = obj
            .get("talk_shortcut_problem")
            .and_then(JsonValue::as_str)
            .map(String::from);
        let problems = obj
            .get("problems")
            .and_then(JsonValue::as_array)
            .map(|a| a.iter().filter_map(JsonValue::as_str).map(String::from).collect())
            .unwrap_or_default();
        Some(Self {
            version,
            checked_at,
            app_path,
            screen_recording,
            screen_frames_seen,
            accessibility,
            microphone,
            model_key,
            provider,
            talk_shortcut_problem,
            problems,
        })
    }

    /// Write `readiness.json` atomically to a private directory.
    pub fn write_to(&self, path: &Path) -> Result<(), String> {
        let json = self.to_json().to_pretty_string();
        write_atomic_private(path, json.as_bytes())
    }

    pub fn read_from(path: &Path) -> Option<Self> {
        let text = fs::read_to_string(path).ok()?;
        let val = JsonValue::parse(&text).ok()?;
        Self::from_json(&val)
    }
}
