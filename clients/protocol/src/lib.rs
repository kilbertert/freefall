//! Client <-> brain wire contract, v1, shared by the Rust clients and the
//! Rust brain. The source of truth is `protocol/freefall-protocol.v1.json`;
//! `clients/core/tests/spec.rs` checks the client side of this file against
//! it and `clients/protocol/tests/spec.rs` the brain side ([`brain`]).

pub mod brain;
pub mod media;

use std::collections::HashSet;
use std::fmt;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

pub const SESSION_PATH: &str = "/v1/session";
pub const DEFAULT_BRAIN_URL: &str = "ws://127.0.0.1:8765/v1/session";

/// Wire limits shared with the Python brain and macOS Swift client (in Unicode scalars).
pub const MAX_MEMORY_CHARS: usize = 2_000;
pub const MAX_ANSWER_INSERT_CHARS: usize = 2_000;
pub const MAX_ROUTINES: usize = 32;
pub const MAX_ROUTINE_STEPS: usize = 40;
pub const MAX_DRAW_EVENT_IDS: usize = 32;
pub const MAX_DRAW_ID_LEN: usize = 24;
/// Default cap for `confirm.request` countdown waits (seconds).
pub const DEFAULT_CONFIRM_WAIT_CAP_S: f64 = 10.0;

/// Default Live provider for desktop apps (matches macOS `LiveProviders.appDefault`).
pub const DEFAULT_LIVE_PROVIDER: &str = "gemini-live:gemini-live-1";
/// Live vendors the desktop app may select (matches macOS `LiveProviders.appVendors`).
pub const APP_LIVE_VENDORS: [&str; 6] = [
    "gemini-live",
    "gemini",
    "gemini-duplex",
    "openai-realtime",
    "realtime",
    "openai",
];

pub mod ev {
    // client -> brain
    pub const SESSION_CREATE: &str = "session.create";
    pub const INPUT_TEXT_APPEND: &str = "input.text.append";
    pub const INPUT_AUDIO_END: &str = "input.audio.end";
    pub const COMMAND_RESULTS: &str = "computer.command.results";
    pub const INPUT_NACK: &str = "computer.input.nack";
    pub const TASK_ACTIVATE: &str = "task.activate";
    pub const TASK_DISMISS: &str = "task.dismiss";
    pub const TASK_FINISH: &str = "task.finish";
    pub const CONFIRM_REPLY: &str = "confirm.reply";
    pub const CLIENT_STATE: &str = "client.state";
    pub const FRAME_META: &str = "media.frame.meta";
    pub const LIVE_START: &str = "live.start";
    pub const LIVE_STOP: &str = "live.stop";
    pub const AX_RESULT: &str = "ax.result";
    pub const AX_ELEMENTS: &str = "ax.elements";
    pub const MEMORY_SET: &str = "memory.set";
    pub const ROUTINES_SET: &str = "routines.set";
    pub const ANSWER_INSERT: &str = "answer.insert";
    pub const DRAW_EVENT: &str = "draw.event";
    // brain -> client
    pub const SESSION_CREATED: &str = "session.created";
    pub const LABEL_UPDATED: &str = "computer.label.updated";
    pub const COMMANDS: &str = "computer.commands";
    pub const SAFETY_STARTED: &str = "computer.safety.started";
    pub const SAFETY_FINISHED: &str = "computer.safety.finished";
    pub const CONFIRM_REQUEST: &str = "confirm.request";
    pub const INK_DRAW: &str = "ink.draw";
    pub const SAY: &str = "say";
    pub const TASK_UPDATED: &str = "task.updated";
    pub const CLOCK_REPORT: &str = "clock.report";
    pub const ERROR: &str = "error";
    pub const LIVE_STATE: &str = "live.state";
    pub const LIVE_TRANSCRIPT: &str = "live.transcript";
    pub const LIVE_ACTIVITY: &str = "live.activity";
    pub const AX_QUERY: &str = "ax.query";
}

pub const CLIENT_TO_BRAIN: [&str; 19] = [
    ev::SESSION_CREATE,
    ev::INPUT_TEXT_APPEND,
    ev::INPUT_AUDIO_END,
    ev::COMMAND_RESULTS,
    ev::INPUT_NACK,
    ev::TASK_ACTIVATE,
    ev::TASK_DISMISS,
    ev::TASK_FINISH,
    ev::CONFIRM_REPLY,
    ev::CLIENT_STATE,
    ev::FRAME_META,
    ev::LIVE_START,
    ev::LIVE_STOP,
    ev::AX_RESULT,
    ev::AX_ELEMENTS,
    ev::MEMORY_SET,
    ev::ROUTINES_SET,
    ev::ANSWER_INSERT,
    ev::DRAW_EVENT,
];
pub const BRAIN_TO_CLIENT: [&str; 15] = [
    ev::SESSION_CREATED,
    ev::LABEL_UPDATED,
    ev::COMMANDS,
    ev::SAFETY_STARTED,
    ev::SAFETY_FINISHED,
    ev::CONFIRM_REQUEST,
    ev::INK_DRAW,
    ev::SAY,
    ev::TASK_UPDATED,
    ev::CLOCK_REPORT,
    ev::ERROR,
    ev::LIVE_STATE,
    ev::LIVE_TRANSCRIPT,
    ev::LIVE_ACTIVITY,
    ev::AX_QUERY,
];

/// Wire capability names (`x-capabilities` in `protocol/freefall-protocol.v1.json`).
pub mod cap {
    pub const AX_QUERY: &str = "ax.query";
    pub const AX_ELEMENTS: &str = "ax.elements";
    pub const LIVE: &str = "live";
    pub const VOICE_OUT: &str = "voice.out";
    pub const DRAW: &str = "draw";
    pub const DRAW_VISIBLE: &str = "draw.visible";
    pub const ROUTINES: &str = "routines";
}

/// Legacy baseline capabilities kept intact for backward compatibility with headless CLI clients.
pub const CAPABILITIES: [&str; 2] = [cap::AX_QUERY, cap::AX_ELEMENTS];

/// All 7 capability flags defined in `protocol/freefall-protocol.v1.json`.
pub const ALL_CAPABILITIES: [&str; 7] = [
    cap::AX_QUERY,
    cap::AX_ELEMENTS,
    cap::LIVE,
    cap::VOICE_OUT,
    cap::DRAW,
    cap::DRAW_VISIBLE,
    cap::ROUTINES,
];

/// Base capabilities advertised by the desktop companion app (matches macOS `Freefall.capabilities`).
pub const DESKTOP_BASE_CAPABILITIES: [&str; 4] = [cap::AX_QUERY, cap::AX_ELEMENTS, cap::LIVE, cap::VOICE_OUT];

/// Dynamic client capability set advertised in `session.create.capabilities`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Capabilities {
    pub ax_query: bool,
    pub ax_elements: bool,
    pub live: bool,
    pub voice_out: bool,
    pub draw: bool,
    pub draw_visible: bool,
    pub routines: bool,
}

impl Capabilities {
    /// Headless baseline: `ax.query`, plus `ax.elements` when bound to a target app.
    pub fn minimal(has_target_app: bool) -> Self {
        Capabilities {
            ax_query: true,
            ax_elements: has_target_app,
            ..Default::default()
        }
    }

    /// Desktop base set (`ax.query`, `ax.elements`, `live`, `voice.out`).
    pub fn desktop_base() -> Self {
        Capabilities {
            ax_query: true,
            ax_elements: true,
            live: true,
            voice_out: true,
            ..Default::default()
        }
    }

    /// Full desktop capability set matching macOS `ClientSession.capabilities`:
    /// `draw` when an overlay is instantiated, `draw.visible` ONLY when
    /// `has_overlay && drawings_visible && !private_mode`, plus optional `routines`.
    pub fn desktop(has_overlay: bool, drawings_visible: bool, private_mode: bool, routines: bool) -> Self {
        Capabilities {
            ax_query: true,
            ax_elements: true,
            live: true,
            voice_out: true,
            draw: has_overlay,
            draw_visible: has_overlay && drawings_visible && !private_mode,
            routines,
        }
    }

    /// Encode to wire capability list in spec order. `draw.visible` is never emitted without `draw`.
    pub fn to_wire(&self) -> Vec<String> {
        let mut out = Vec::with_capacity(7);
        if self.ax_query {
            out.push(cap::AX_QUERY.to_string());
        }
        if self.ax_elements {
            out.push(cap::AX_ELEMENTS.to_string());
        }
        if self.live {
            out.push(cap::LIVE.to_string());
        }
        if self.voice_out {
            out.push(cap::VOICE_OUT.to_string());
        }
        if self.draw {
            out.push(cap::DRAW.to_string());
            if self.draw_visible {
                out.push(cap::DRAW_VISIBLE.to_string());
            }
        }
        if self.routines {
            out.push(cap::ROUTINES.to_string());
        }
        out
    }

    pub fn from_wire<S: AsRef<str>>(caps: &[S]) -> Self {
        let has = |name: &str| caps.iter().any(|c| c.as_ref() == name);
        let draw = has(cap::DRAW);
        Capabilities {
            ax_query: has(cap::AX_QUERY),
            ax_elements: has(cap::AX_ELEMENTS),
            live: has(cap::LIVE),
            voice_out: has(cap::VOICE_OUT),
            draw,
            draw_visible: draw && has(cap::DRAW_VISIBLE),
            routines: has(cap::ROUTINES),
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    /// Plan every event, post nothing. The default.
    #[default]
    DryRun,
    /// Act on the bound target app only, without the user's pointer.
    Background,
    /// Post real input; needs explicit drive consent.
    Drive,
    /// Explain, point and draw; never act. The client refuses every
    /// input-posting command itself, whatever the brain sends.
    Guide,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::DryRun => "dry-run",
            Mode::Background => "background",
            Mode::Drive => "drive",
            Mode::Guide => "guide",
        }
    }
    pub fn parse(s: &str) -> Option<Mode> {
        match s {
            "dry-run" => Some(Mode::DryRun),
            "background" => Some(Mode::Background),
            "drive" => Some(Mode::Drive),
            "guide" => Some(Mode::Guide),
            _ => None,
        }
    }
    /// Modes where nothing is ever posted to an app.
    pub fn posts_nothing(self) -> bool {
        matches!(self, Mode::DryRun | Mode::Guide)
    }
}

/// `platform` in `session.create`: which keyboard the planner writes for
/// (ctrl shortcuts on Windows and Linux, cmd on macOS).
pub const PLATFORMS: [&str; 3] = ["macos", "windows", "linux"];

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    Macos,
    Windows,
    Linux,
}

/// `capture` in `session.create`: whole display (`screen`) or Private mode (`app`).
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Capture {
    Screen,
    App,
}

/// The platform a client binary declares, from its name: "freefall-windows/…"
/// is windows, "freefall-linux/…" linux. Other names (tests) declare none and
/// the brain assumes macOS.
pub fn platform_of(client_name: &str) -> Option<&'static str> {
    let base = client_name.split('/').next().unwrap_or_default();
    match base {
        "freefall-windows" => Some("windows"),
        "freefall-linux" => Some("linux"),
        _ => None,
    }
}

/// Effective confirmation wait time in seconds: the shorter of the brain's
/// `countdown_s` and the client's `limit_s`, with non-positive or non-finite
/// values falling back to [`DEFAULT_CONFIRM_WAIT_CAP_S`] (10 s).
/// Mirrors macOS `ClientSession.confirmWait(requested:limit:)`.
pub fn confirm_wait(requested_s: f64, limit_s: f64) -> f64 {
    let cap = if limit_s.is_finite() && limit_s > 0.0 {
        limit_s
    } else {
        DEFAULT_CONFIRM_WAIT_CAP_S
    };
    let asked = if requested_s.is_finite() && requested_s > 0.0 {
        requested_s
    } else {
        cap
    };
    asked.min(cap)
}

/// Returns `spec` when its vendor is allowed for the desktop app, else [`DEFAULT_LIVE_PROVIDER`].
/// Mirrors macOS `LiveProviders.forApp(_:)`.
pub fn live_provider_for_app(spec: Option<&str>) -> String {
    if let Some(s) = spec {
        let vendor = s.split(':').next().unwrap_or_default().to_ascii_lowercase();
        if APP_LIVE_VENDORS.contains(&vendor.as_str()) {
            return s.to_string();
        }
    }
    DEFAULT_LIVE_PROVIDER.to_string()
}

/// Validates a drawing `@id` against `^[A-Za-z0-9_-]{1,24}$`.
pub fn is_valid_draw_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_DRAW_ID_LEN
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Truncate `text` to at most `max_scalars` Unicode scalar values (Python code points).
pub fn prefix_scalars(text: &str, max_scalars: usize) -> String {
    text.chars().take(max_scalars).collect()
}

/// Unicode General Category `Cf` (Format) code points (Unicode 15.1, matching Python `unicodedata`).
fn is_unicode_format(c: char) -> bool {
    matches!(
        c as u32,
        0x00AD
            | 0x0600..=0x0605
            | 0x061C
            | 0x06DD
            | 0x070F
            | 0x0890..=0x0891
            | 0x08E2
            | 0x180E
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x2064
            | 0x2066..=0x206F
            | 0xFEFF
            | 0xFFF9..=0xFFFB
            | 0x110BD
            | 0x110CD
            | 0x13430..=0x1343F
            | 0x1BCA0..=0x1BCA3
            | 0x1D173..=0x1D17A
            | 0xE0001
            | 0xE0020..=0xE007F
    )
}

/// Sanitize an answer for `answer.insert` (mirrors macOS `AnswerText.forInsert` and
/// Python `server/session.py:insert_text`): collapse whitespace/newlines to a single
/// ASCII space, remove Unicode `Cc` (control) and `Cf` (format) scalars, and cap at
/// [`MAX_ANSWER_INSERT_CHARS`] Unicode scalars. Returns `None` when empty.
pub fn sanitize_answer_insert(text: &str) -> Option<String> {
    let mut words: Vec<String> = Vec::new();
    for raw in text.split_whitespace() {
        let cleaned: String = raw
            .chars()
            .filter(|&c| !c.is_control() && !is_unicode_format(c))
            .collect();
        if !cleaned.is_empty() {
            words.push(cleaned);
        }
    }
    if words.is_empty() {
        return None;
    }
    let joined = words.join(" ");
    Some(prefix_scalars(&joined, MAX_ANSWER_INSERT_CHARS))
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Envelope {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default)]
    pub ts: f64,
    pub data: Value,
}

// ------------------------------------------------------------------ client -> brain

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct DisplayInfo {
    pub id: u32,
    pub width_pt: f64,
    pub height_pt: f64,
    pub scale: f64,
    pub origin: [f64; 2],
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct SessionCreate {
    pub client: String,
    pub displays: Vec<DisplayInfo>,
    pub modes: Vec<Mode>,
    pub mode: Mode,
    pub input_backend: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_app: Option<String>,
    pub capabilities: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drive_consent: Option<bool>,
    /// Whole display (`screen`) or Private mode (`app`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture: Option<Capture>,
    /// `false`: the user turned confirmations off (only quit/close still ask).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmations: Option<bool>,
    /// macos, windows or linux; absent: the brain assumes its own OS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
    /// `false`: the user's per-app notes are never sent to the model in this session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_notes: Option<bool>,
    /// The owner proof of a client whose launcher started the brain: a
    /// fresh nonce and HMAC-SHA256(token, "freefall owner app\n" + nonce).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_nonce: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_proof: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct InputTextAppend {
    pub text: String,
    /// A History replay: the task starts with origin model, never remembered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay: Option<bool>,
    /// The explicit Run button: the text names a routine, never a new prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routine_only: Option<bool>,
    /// On-device transcript of a push to talk after `speech_fallback`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spoken: Option<bool>,
}

impl InputTextAppend {
    pub fn new(text: impl Into<String>) -> Self {
        InputTextAppend {
            text: text.into(),
            replay: None,
            routine_only: None,
            spoken: None,
        }
    }

    pub fn with_replay(mut self, replay: bool) -> Self {
        self.replay = replay.then_some(true);
        self
    }

    pub fn with_routine_only(mut self, routine_only: bool) -> Self {
        self.routine_only = routine_only.then_some(true);
        self
    }

    pub fn with_spoken(mut self, spoken: bool) -> Self {
        self.spoken = spoken.then_some(true);
        self
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(deny_unknown_fields)]
pub struct Empty {}

/// `live.stop` carries an empty object (`{}`).
pub type LiveStop = Empty;

/// `input.audio.end`: `{}` per the strict `Empty` schema, or `{"pointer": {"x", "y"}}`
/// as sent by desktop apps on push-to-talk release so instant commands ("click") know
/// where the cursor was (accepted by `server/session.py`).
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct InputAudioEnd {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pointer: Option<Point>,
}

impl InputAudioEnd {
    pub fn empty() -> Self {
        InputAudioEnd { pointer: None }
    }

    /// Matches macOS `ClientSession.endAudio`: rounds pointer coordinates to whole points.
    pub fn at_pointer(x: f64, y: f64) -> Self {
        InputAudioEnd {
            pointer: Some(Point {
                x: x.round(),
                y: y.round(),
            }),
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct FrameMeta {
    pub seq: u32,
    pub width: u32,
    pub height: u32,
    pub display: u32,
    pub scale: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed_rect: Option<Vec<i64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<[f64; 4]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows: Option<u32>,
    /// When the pixels were captured (session clock, never after the frame's
    /// ts). The brain counts a frame captured after a command's `at` as
    /// showing it, even when the frame arrives before the acknowledgement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub captured: Option<f64>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct CommandResult {
    pub cmd_id: String,
    pub ok: bool,
    pub at: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed: Option<Value>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct CommandResults {
    pub results: Vec<CommandResult>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum NackScope {
    UserInput,
    Escape,
    Permission,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct InputNack {
    pub scope: NackScope,
    pub cmd_ids: Vec<String>,
    pub released: Vec<String>,
}

/// A task id: the brain's own integer, or a string a client echoes back.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Hash)]
#[serde(untagged)]
pub enum TaskId {
    Int(i64),
    Str(String),
}

impl fmt::Display for TaskId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TaskId::Int(n) => write!(f, "{n}"),
            TaskId::Str(s) => f.write_str(s),
        }
    }
}

impl From<i64> for TaskId {
    fn from(n: i64) -> Self {
        TaskId::Int(n)
    }
}

impl From<u64> for TaskId {
    fn from(n: u64) -> Self {
        match i64::try_from(n) {
            Ok(i) => TaskId::Int(i),
            Err(_) => TaskId::Str(n.to_string()),
        }
    }
}

impl From<String> for TaskId {
    fn from(s: String) -> Self {
        TaskId::Str(s)
    }
}

impl From<&str> for TaskId {
    fn from(s: &str) -> Self {
        TaskId::Str(s.to_string())
    }
}

/// Payload for `task.activate`, `task.dismiss`, and `task.finish`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TaskAction {
    pub task_id: TaskId,
}

impl TaskAction {
    pub fn new(task_id: impl Into<TaskId>) -> Self {
        TaskAction {
            task_id: task_id.into(),
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ConfirmReply {
    pub confirm_id: String,
    pub approved: bool,
}

impl ConfirmReply {
    pub fn new(confirm_id: impl Into<String>, approved: bool) -> Self {
        ConfirmReply {
            confirm_id: confirm_id.into(),
            approved,
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

/// The focused element of the target app: what Space or Return would press.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AxFocus {
    pub role: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_cmd: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ClientState {
    pub held: Vec<String>,
    /// The target's name when it is frontmost, else null: never another app's name.
    pub frontmost_app: Option<String>,
    /// Bundle/app id of the app `frontmost_app` names, under the same rule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frontmost_bundle: Option<String>,
    pub pointer: Point,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drive_consent: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ax_focus: Option<AxFocus>,
    /// Reason frames are currently held (e.g., password field focused or AX unavailable).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frames_held: Option<String>,
    /// Session clock timestamp when the frame hold began.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frames_held_since: Option<f64>,
}

impl ClientState {
    pub fn new(held: Vec<String>, frontmost_app: Option<String>, pointer: Point) -> Self {
        ClientState {
            held,
            frontmost_app,
            frontmost_bundle: None,
            pointer,
            drive_consent: None,
            ax_focus: None,
            frames_held: None,
            frames_held_since: None,
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct LiveStart {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Spoken replies are opt-in: anything but `Some(true)` keeps the voice silent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speak: Option<bool>,
}

impl LiveStart {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_provider(mut self, provider: impl Into<String>) -> Self {
        self.provider = Some(provider.into());
        self
    }

    pub fn with_speak(mut self, speak: bool) -> Self {
        self.speak = Some(speak);
        self
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
#[serde(deny_unknown_fields)]
pub struct AxElement {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub n: Option<u32>,
    pub role: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// `Some(false)` for a disabled element; omitted when enabled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Accessibility help text (tooltip).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
    /// For an element with no name: its nearest named ancestor (not a window).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ancestor: Option<String>,
    /// Title and text of the dialog, sheet or alert the element sits in
    /// (`Delete "Report 12"? This cannot be undone.`), for the brain's
    /// safety gate; omitted outside a dialog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dialog: Option<String>,
    /// Open menu, popover, sheet or dialog the element sits in (`menu`, `popover`, `sheet`, `dialog`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer: Option<String>,
    pub x: i64,
    pub y: i64,
    pub w: i64,
    pub h: i64,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct AxElements {
    pub table: String,
    pub frame_seq: u32,
    pub frame: [u32; 2],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elements: Option<Vec<AxElement>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truncated: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unchanged: Option<bool>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct AxResult {
    pub query_id: String,
    pub app: Option<String>,
    pub elements: Vec<AxElement>,
    /// Target app's window rectangles `[x, y, w, h]` in frame pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows: Option<Vec<[i64; 4]>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame: Option<[u32; 2]>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct MemorySet {
    pub text: String,
}

impl MemorySet {
    /// Create a `memory.set` payload capped at [`MAX_MEMORY_CHARS`] Unicode scalars.
    pub fn capped(text: &str) -> Self {
        MemorySet {
            text: prefix_scalars(text, MAX_MEMORY_CHARS),
        }
    }

    pub fn clear() -> Self {
        MemorySet { text: String::new() }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum RoutineAction {
    Press,
    Focus,
    Type,
    Plan,
}

/// One routine step. Which fields an action needs (`role` and `label`, and `word`
/// for `type`) is checked where the brain builds the routine catalog.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RoutineStep {
    pub action: RoutineAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub word: Option<u32>,
}

impl RoutineStep {
    pub fn press(role: impl Into<String>, label: impl Into<String>) -> Self {
        RoutineStep {
            action: RoutineAction::Press,
            role: Some(role.into()),
            label: Some(label.into()),
            word: None,
        }
    }

    pub fn focus(role: impl Into<String>, label: impl Into<String>) -> Self {
        RoutineStep {
            action: RoutineAction::Focus,
            role: Some(role.into()),
            label: Some(label.into()),
            word: None,
        }
    }

    pub fn type_word(role: impl Into<String>, label: impl Into<String>, word: u32) -> Self {
        RoutineStep {
            action: RoutineAction::Type,
            role: Some(role.into()),
            label: Some(label.into()),
            word: Some(word),
        }
    }

    pub fn plan() -> Self {
        RoutineStep {
            action: RoutineAction::Plan,
            role: None,
            label: None,
            word: None,
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RoutinePlan {
    pub request: String,
    pub target: String,
    pub steps: Vec<RoutineStep>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Routine {
    pub name: String,
    pub plan: RoutinePlan,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq, Default)]
#[serde(deny_unknown_fields)]
pub struct RoutinesSet {
    pub routines: Vec<Routine>,
}

impl RoutinesSet {
    pub fn clear() -> Self {
        RoutinesSet { routines: Vec::new() }
    }

    /// Validate routine counts, normalized name uniqueness, and schema string/step bounds.
    pub fn validate(&self) -> Result<(), String> {
        fn check_text(s: &str, max: usize, what: &str) -> Result<(), String> {
            let len = s.chars().count();
            if len == 0 || len > max || s.trim().is_empty() || s.chars().any(char::is_control) {
                return Err(format!("{what} must be 1..={max} non-blank printable characters"));
            }
            Ok(())
        }
        fn check_role_label(step: &RoutineStep) -> Result<(), String> {
            let role = step.role.as_deref().ok_or("routine step needs role")?;
            let label = step.label.as_deref().ok_or("routine step needs label")?;
            check_text(role, 64, "routine step role")?;
            check_text(label, 200, "routine step label")
        }

        if self.routines.len() > MAX_ROUTINES {
            return Err(format!("too many routines (max {MAX_ROUTINES})"));
        }
        let mut seen_names = HashSet::with_capacity(self.routines.len());
        for r in &self.routines {
            check_text(&r.name, 80, "routine name")?;
            let norm = r.name.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
            if !seen_names.insert(norm) {
                return Err(format!("duplicate routine name {:?}", r.name));
            }
            check_text(&r.plan.request, 512, "routine request")?;
            check_text(&r.plan.target, 256, "routine target")?;
            if r.plan.steps.is_empty() || r.plan.steps.len() > MAX_ROUTINE_STEPS {
                return Err(format!("routine steps must be 1..={MAX_ROUTINE_STEPS}"));
            }
            for step in &r.plan.steps {
                match step.action {
                    RoutineAction::Plan => {
                        if step.word.is_some() {
                            return Err("plan routine step cannot take a word index".into());
                        }
                        match (&step.role, &step.label) {
                            (None, None) => {}
                            (Some(_), Some(_)) => check_role_label(step)?,
                            _ => return Err("plan routine step must provide both role and label or neither".into()),
                        }
                    }
                    RoutineAction::Press | RoutineAction::Focus => {
                        if step.word.is_some() {
                            return Err("press/focus routine step cannot take a word index".into());
                        }
                        check_role_label(step)?;
                    }
                    RoutineAction::Type => {
                        check_role_label(step)?;
                        if !step.word.is_some_and(|w| (1..=512).contains(&w)) {
                            return Err("type routine step needs word (1..=512)".into());
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct AnswerInsert {
    pub text: String,
}

impl AnswerInsert {
    /// Sanitize `text` with [`sanitize_answer_insert`]. Returns `None` if nothing remains.
    pub fn sanitized(text: &str) -> Option<Self> {
        sanitize_answer_insert(text).map(|text| AnswerInsert { text })
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum DrawKind {
    Cleared,
    Dismissed,
    Moved,
    Paused,
    Resumed,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum DrawBy {
    User,
    Client,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct DrawEvent {
    pub kind: DrawKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ids: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<DrawBy>,
}

impl DrawEvent {
    /// Mirrors macOS `DrawEvent(kind:ids:byUser:)`: keeps at most 32 valid `@id`s,
    /// omits `ids` when empty, and sets `by` to `"user"` or `"client"`.
    pub fn new(kind: DrawKind, ids: Vec<String>, by_user: bool) -> Self {
        let filtered: Vec<String> = ids
            .into_iter()
            .filter(|id| is_valid_draw_id(id))
            .take(MAX_DRAW_EVENT_IDS)
            .collect();
        DrawEvent {
            kind,
            ids: (!filtered.is_empty()).then_some(filtered),
            by: Some(if by_user { DrawBy::User } else { DrawBy::Client }),
        }
    }

    pub fn cleared(by_user: bool) -> Self {
        Self::new(DrawKind::Cleared, Vec::new(), by_user)
    }

    pub fn dismissed(ids: Vec<String>, by_user: bool) -> Self {
        Self::new(DrawKind::Dismissed, ids, by_user)
    }

    pub fn moved(ids: Vec<String>, by_user: bool) -> Self {
        Self::new(DrawKind::Moved, ids, by_user)
    }

    pub fn paused(by_user: bool) -> Self {
        Self::new(DrawKind::Paused, Vec::new(), by_user)
    }

    pub fn resumed(by_user: bool) -> Self {
        Self::new(DrawKind::Resumed, Vec::new(), by_user)
    }
}

// ------------------------------------------------------------------ brain -> client

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct SessionCreated {
    pub session: String,
    pub brain: String,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub decider: Option<String>,
    /// The brain's speech-to-text spec. Absent from older brains.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stt: Option<String>,
    /// Whether the brain accepts `routines.set` from this client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routines: Option<bool>,
    /// Speech-to-text runs on this computer. Absent from older brains.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_local: Option<bool>,
    /// The brain's answer to the owner proof: HMAC-SHA256(token,
    /// "freefall owner brain\n" + nonce). Absent when no proof was asked or
    /// the brain holds no token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_proof: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct LabelUpdated {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

impl LabelUpdated {
    /// Resting `"Listening"` renders as `"Idle"` unless the microphone is capturing.
    /// Mirrors macOS `ClientSession.shownLabel(_:microphoneOpen:)`.
    pub fn shown_label(&self, microphone_open: bool) -> &str {
        if !microphone_open && self.label == "Listening" {
            "Idle"
        } else {
            &self.label
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub struct Target {
    pub x: f64,
    pub y: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<u32>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct ElementRef {
    pub table: String,
    pub n: u32,
}

/// `copy X Y W H` image payload cut by the brain from the frame.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CommandImage {
    pub png: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct WireCommand {
    pub cmd_id: String,
    pub line: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_seq: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<Mode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<Target>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub element: Option<ElementRef>,
    /// Fast safety path: act through AX only; refuse with `ax_focus_failed` instead of coordinate fallback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ax_only: Option<bool>,
    /// Only with a `copy X Y W H` line: cropped region as base64 PNG.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<CommandImage>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Commands {
    pub cmds: Vec<WireCommand>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_seq: Option<u32>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SafetyOutcome {
    Allow,
    Confirm,
    Block,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SafetyTarget {
    pub x: f64,
    pub y: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<u32>,
}

/// `computer.safety.started` and `computer.safety.finished`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SafetyEvent {
    pub cmd_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub risk: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<SafetyOutcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Only on `computer.safety.started` for a line that acts at a point:
    /// where it will act, in pixels of frame `frame_seq` (feedback only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<SafetyTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_seq: Option<u32>,
    /// Only on a second `computer.safety.finished` for a line that sent a
    /// target but was not sent after all: the overlay goes back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub withdrawn: Option<bool>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ConfirmRequest {
    pub confirm_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cmd_id: Option<String>,
    pub summary: String,
    pub countdown_s: f64,
}

impl ConfirmRequest {
    /// Effective confirmation countdown capped by `limit_s` (default 10 s cap).
    pub fn effective_wait(&self, limit_s: f64) -> f64 {
        confirm_wait(self.countdown_s, limit_s)
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum InkShape {
    Circle,
    Rect,
    Arrow,
    Line,
    Text,
    Clear,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct InkDraw {
    pub shape: InkShape,
    pub params: Map<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_ms: Option<u64>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Say {
    pub text: String,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct ErrorEvent {
    pub code: String,
    pub message: String,
    /// Push to talk only: the brain could not transcribe the recording, so a
    /// client may transcribe its own copy on device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speech_fallback: Option<bool>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct AxQuery {
    pub query_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum TaskOrigin {
    User,
    Model,
}

fn deserialize_notes<'de, D>(deserializer: D) -> Result<Option<Vec<String>>, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum OneOrMany {
        Many(Vec<String>),
        One(String),
    }
    let v: Option<OneOrMany> = Option::deserialize(deserializer)?;
    Ok(v.map(|n| match n {
        OneOrMany::Many(list) => list,
        OneOrMany::One(s) => vec![s],
    }))
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct TaskUpdated {
    pub task_id: TaskId,
    pub state: String,
    pub title: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_notes"
    )]
    pub notes: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routine: Option<RoutinePlan>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<TaskOrigin>,
}

impl TaskUpdated {
    pub fn started_by_user(&self) -> bool {
        self.origin == Some(TaskOrigin::User)
    }
}

/// Latency of one command, in milliseconds per stage.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ClockReport {
    pub cmd_id: String,
    #[serde(default)]
    pub obs: Option<f64>,
    #[serde(default)]
    pub net: Option<f64>,
    #[serde(default)]
    pub inf: Option<f64>,
    #[serde(default)]
    pub line: Option<f64>,
    #[serde(default)]
    pub disp: Option<f64>,
    #[serde(default)]
    pub app: Option<f64>,
    #[serde(default)]
    pub fb: Option<f64>,
}

/// The 6 UI timing bars derived from [`ClockReport`] (`obs -> see`, `net -> send`,
/// `inf -> think`, `disp -> act`, `app -> app`, `fb -> check`; `line` omitted)
/// plus confirmation wait time (`waited_ms`), matching macOS `TaskBook`/`HistoryView`.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Default)]
pub struct StepClocks {
    pub see_ms: Option<f64>,
    pub send_ms: Option<f64>,
    pub think_ms: Option<f64>,
    pub act_ms: Option<f64>,
    pub app_ms: Option<f64>,
    pub check_ms: Option<f64>,
    pub waited_ms: f64,
}

impl ClockReport {
    pub fn to_step_clocks(&self, waited_ms: f64) -> StepClocks {
        StepClocks {
            see_ms: self.obs,
            send_ms: self.net,
            think_ms: self.inf,
            act_ms: self.disp,
            app_ms: self.app,
            check_ms: self.fb,
            waited_ms: if waited_ms.is_finite() && waited_ms > 0.0 {
                waited_ms
            } else {
                0.0
            },
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct LiveState {
    pub on: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fps: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_rate: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Speaker {
    User,
    Agent,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct LiveTranscript {
    pub role: Speaker,
    pub text: String,
    #[serde(rename = "final", default, skip_serializing_if = "Option::is_none")]
    pub is_final: Option<bool>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct LiveActivity {
    pub who: Speaker,
    pub active: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interrupted: Option<bool>,
}

/// A decoded brain event covering all 15 `BRAIN_TO_CLIENT` wire events.
#[derive(Debug, Clone, PartialEq)]
pub enum BrainEvent {
    SessionCreated(SessionCreated),
    Label(LabelUpdated),
    Commands(Commands),
    SafetyStarted(SafetyEvent),
    SafetyFinished(SafetyEvent),
    ConfirmRequest(ConfirmRequest),
    InkDraw(InkDraw),
    Say(Say),
    TaskUpdated(TaskUpdated),
    ClockReport(ClockReport),
    Error(ErrorEvent),
    LiveState(LiveState),
    LiveTranscript(LiveTranscript),
    LiveActivity(LiveActivity),
    AxQuery(AxQuery),
}

impl BrainEvent {
    pub fn kind(&self) -> &'static str {
        match self {
            BrainEvent::SessionCreated(_) => ev::SESSION_CREATED,
            BrainEvent::Label(_) => ev::LABEL_UPDATED,
            BrainEvent::Commands(_) => ev::COMMANDS,
            BrainEvent::SafetyStarted(_) => ev::SAFETY_STARTED,
            BrainEvent::SafetyFinished(_) => ev::SAFETY_FINISHED,
            BrainEvent::ConfirmRequest(_) => ev::CONFIRM_REQUEST,
            BrainEvent::InkDraw(_) => ev::INK_DRAW,
            BrainEvent::Say(_) => ev::SAY,
            BrainEvent::TaskUpdated(_) => ev::TASK_UPDATED,
            BrainEvent::ClockReport(_) => ev::CLOCK_REPORT,
            BrainEvent::Error(_) => ev::ERROR,
            BrainEvent::LiveState(_) => ev::LIVE_STATE,
            BrainEvent::LiveTranscript(_) => ev::LIVE_TRANSCRIPT,
            BrainEvent::LiveActivity(_) => ev::LIVE_ACTIVITY,
            BrainEvent::AxQuery(_) => ev::AX_QUERY,
        }
    }

    pub fn parse(text: &str) -> Result<BrainEvent, String> {
        let env: Envelope = serde_json::from_str(text).map_err(|e| format!("bad envelope: {e}"))?;
        fn data<T: serde::de::DeserializeOwned>(env: &Envelope) -> Result<T, String> {
            serde_json::from_value(env.data.clone()).map_err(|e| format!("bad {} data: {e}", env.kind))
        }
        Ok(match env.kind.as_str() {
            ev::SESSION_CREATED => BrainEvent::SessionCreated(data(&env)?),
            ev::LABEL_UPDATED => BrainEvent::Label(data(&env)?),
            ev::COMMANDS => {
                let mut batch: Commands = data(&env)?;
                // As on Swift, the batch supplies only missing frame references.
                // The session still handles legacy seq and validates the mapping.
                if let Some(seq) = batch.frame_seq {
                    for cmd in &mut batch.cmds {
                        cmd.frame_seq.get_or_insert(seq);
                    }
                }
                BrainEvent::Commands(batch)
            }
            ev::SAFETY_STARTED => BrainEvent::SafetyStarted(data(&env)?),
            ev::SAFETY_FINISHED => BrainEvent::SafetyFinished(data(&env)?),
            ev::CONFIRM_REQUEST => BrainEvent::ConfirmRequest(data(&env)?),
            ev::INK_DRAW => BrainEvent::InkDraw(data(&env)?),
            ev::SAY => BrainEvent::Say(data(&env)?),
            ev::TASK_UPDATED => BrainEvent::TaskUpdated(data(&env)?),
            ev::CLOCK_REPORT => BrainEvent::ClockReport(data(&env)?),
            ev::ERROR => BrainEvent::Error(data(&env)?),
            ev::LIVE_STATE => BrainEvent::LiveState(data(&env)?),
            ev::LIVE_TRANSCRIPT => BrainEvent::LiveTranscript(data(&env)?),
            ev::LIVE_ACTIVITY => BrainEvent::LiveActivity(data(&env)?),
            ev::AX_QUERY => BrainEvent::AxQuery(data(&env)?),
            other => return Err(format!("unknown event {other}")),
        })
    }
}

/// One client envelope as JSON text.
pub fn encode(kind: &str, session: Option<&str>, ts: f64, id: u64, data: &impl Serialize) -> String {
    let env = Envelope {
        kind: kind.to_string(),
        id: Some(format!("evt_{id:016x}")),
        session: session.map(str::to_string),
        ts,
        data: serde_json::to_value(data).expect("payload serializes"),
    };
    serde_json::to_string(&env).expect("envelope serializes")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_use_wire_names() {
        assert_eq!(serde_json::to_string(&Mode::DryRun).unwrap(), "\"dry-run\"");
        assert_eq!(Mode::parse("drive"), Some(Mode::Drive));
        assert_eq!(Mode::default(), Mode::DryRun);
        assert_eq!(serde_json::to_string(&Mode::Guide).unwrap(), "\"guide\"");
        assert_eq!(Mode::parse("guide"), Some(Mode::Guide));
        assert!(Mode::Guide.posts_nothing() && Mode::DryRun.posts_nothing() && !Mode::Background.posts_nothing());
    }

    #[test]
    fn platform_comes_from_the_client_binary() {
        assert_eq!(platform_of("freefall-windows/0.1"), Some("windows"));
        assert_eq!(platform_of("freefall-linux/0.1"), Some("linux"));
        assert_eq!(platform_of("freefall-test/0.1"), None);
        assert_eq!(platform_of("freefall-windows-evil/0.1"), None);
        assert!(PLATFORMS.contains(&"windows"));
    }

    #[test]
    fn parses_all_brain_events_and_rejects_unknown_events() {
        let text = r#"{"type":"computer.commands","id":"e","session":"s","ts":1,
            "data":{"cmds":[{"cmd_id":"c1","line":"click 10 20","seq":3,"frame_seq":3,"mode":"dry-run",
            "target":{"x":10,"y":20,"display":1}}]}}"#;
        match BrainEvent::parse(text).unwrap() {
            BrainEvent::Commands(c) => {
                assert_eq!(c.cmds[0].mode, Some(Mode::DryRun));
                assert_eq!(c.cmds[0].target.unwrap().display, Some(1));
            }
            other => panic!("{other:?}"),
        }
        assert!(BrainEvent::parse(r#"{"type":"nope","data":{}}"#).is_err());
        let clock =
            BrainEvent::parse(r#"{"type":"clock.report","data":{"cmd_id":"c","obs":12.5,"inf":300.0}}"#).unwrap();
        match clock {
            BrainEvent::ClockReport(r) => {
                assert_eq!(r.cmd_id, "c");
                let ui = r.to_step_clocks(420.0);
                assert_eq!(ui.see_ms, Some(12.5));
                assert_eq!(ui.think_ms, Some(300.0));
                assert_eq!(ui.waited_ms, 420.0);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn dynamic_capabilities_gate_draw_visible() {
        assert_eq!(CAPABILITIES, ["ax.query", "ax.elements"]);
        assert_eq!(
            Capabilities::desktop(true, true, false, true).to_wire(),
            ALL_CAPABILITIES
        );
        // Private mode suppresses draw.visible while keeping draw.
        assert_eq!(
            Capabilities::desktop(true, true, true, false).to_wire(),
            ["ax.query", "ax.elements", "live", "voice.out", "draw"]
        );
        // No overlay suppresses both draw and draw.visible.
        assert_eq!(
            Capabilities::desktop(false, true, false, false).to_wire(),
            DESKTOP_BASE_CAPABILITIES
        );
        let parsed = Capabilities::from_wire(&["ax.query", "draw.visible"]);
        assert!(!parsed.draw && !parsed.draw_visible);
    }

    #[test]
    fn confirm_wait_caps_and_falls_back_to_10s() {
        assert_eq!(confirm_wait(60.0, 3.0), 3.0);
        assert_eq!(confirm_wait(2.0, 3.0), 2.0);
        assert_eq!(confirm_wait(60.0, 0.0), 10.0);
        assert_eq!(confirm_wait(f64::NAN, 5.0), 5.0);
        assert_eq!(confirm_wait(-1.0, f64::INFINITY), 10.0);
    }

    #[test]
    fn sanitize_answer_insert_collapses_whitespace_and_strips_controls_and_format() {
        // Bidi override U+202E, zero-width space U+200B, control U+001B, newlines/tabs
        let raw = "  Hello\u{202E}\u{200B}\t\nworld\x1b!\n";
        assert_eq!(sanitize_answer_insert(raw).as_deref(), Some("Hello world!"));
        assert_eq!(sanitize_answer_insert(" \n\t\u{200B}\u{FEFF} "), None);
        let long = "é".repeat(MAX_ANSWER_INSERT_CHARS + 50);
        assert_eq!(
            sanitize_answer_insert(&long).unwrap().chars().count(),
            MAX_ANSWER_INSERT_CHARS
        );
    }

    #[test]
    fn live_provider_filters_untrusted_vendors() {
        assert_eq!(live_provider_for_app(None), DEFAULT_LIVE_PROVIDER);
        assert_eq!(live_provider_for_app(Some("fake:fixture")), DEFAULT_LIVE_PROVIDER);
        assert_eq!(
            live_provider_for_app(Some("openai-realtime:gpt-realtime-2.1")),
            "openai-realtime:gpt-realtime-2.1"
        );
        assert_eq!(
            live_provider_for_app(Some("gemini-duplex:gemini-live-duplex-1")),
            "gemini-duplex:gemini-live-duplex-1"
        );
    }

    #[test]
    fn draw_event_and_task_notes_parity() {
        let ev = DrawEvent::dismissed(vec!["save".into(), "bad id!".into(), "box_1".into()], true);
        assert_eq!(ev.ids, Some(vec!["save".into(), "box_1".into()]));
        assert_eq!(ev.by, Some(DrawBy::User));

        let single_note: TaskUpdated =
            serde_json::from_str(r#"{"task_id":1,"state":"active","title":"t","notes":"one","origin":"user"}"#)
                .unwrap();
        assert_eq!(single_note.notes, Some(vec!["one".into()]));
        assert!(single_note.started_by_user());
    }

    #[test]
    fn routines_validation_enforces_schema_bounds_non_blank_and_uniqueness() {
        let base = |name: &str, steps: Vec<RoutineStep>| Routine {
            name: name.into(),
            plan: RoutinePlan {
                request: "Export report".into(),
                target: "FixtureApp".into(),
                steps,
            },
        };
        let valid = RoutinesSet {
            routines: vec![
                base(
                    "weekly report",
                    vec![
                        RoutineStep::press("AXButton", "Export"),
                        RoutineStep::plan(),
                        RoutineStep {
                            action: RoutineAction::Plan,
                            role: Some("AXButton".into()),
                            label: Some("Done".into()),
                            word: None,
                        },
                    ],
                ),
                base(
                    "daily summary",
                    vec![RoutineStep::type_word("AXSearchField", "Search", 1)],
                ),
            ],
        };
        assert!(valid.validate().is_ok());

        // Plan step with empty or whitespace-only role/label is rejected.
        let empty_plan = RoutinesSet {
            routines: vec![base(
                "r1",
                vec![RoutineStep {
                    action: RoutineAction::Plan,
                    role: Some(String::new()),
                    label: Some(String::new()),
                    word: None,
                }],
            )],
        };
        assert!(empty_plan.validate().is_err());

        // Role > 64 chars or label > 200 chars rejected across all actions (including Plan).
        let long_role = RoutinesSet {
            routines: vec![base("r1", vec![RoutineStep::press("a".repeat(65), "OK")])],
        };
        assert!(long_role.validate().is_err());
        let long_label = RoutinesSet {
            routines: vec![base(
                "r1",
                vec![RoutineStep {
                    action: RoutineAction::Plan,
                    role: Some("AXButton".into()),
                    label: Some("x".repeat(201)),
                    word: None,
                }],
            )],
        };
        assert!(long_label.validate().is_err());

        // Whitespace-only name / request / target / role / label rejected.
        assert!(
            RoutinesSet {
                routines: vec![base("   ", vec![RoutineStep::plan()])]
            }
            .validate()
            .is_err()
        );
        let mut blank_req = base("ok", vec![RoutineStep::plan()]);
        blank_req.plan.request = " \t ".into();
        assert!(
            RoutinesSet {
                routines: vec![blank_req]
            }
            .validate()
            .is_err()
        );
        let mut blank_target = base("ok", vec![RoutineStep::plan()]);
        blank_target.plan.target = "   ".into();
        assert!(
            RoutinesSet {
                routines: vec![blank_target]
            }
            .validate()
            .is_err()
        );
        assert!(
            RoutinesSet {
                routines: vec![base("ok", vec![RoutineStep::focus("   ", "Search")])]
            }
            .validate()
            .is_err()
        );
        assert!(
            RoutinesSet {
                routines: vec![base("ok", vec![RoutineStep::focus("AXTextField", "   ")])]
            }
            .validate()
            .is_err()
        );

        // Duplicate normalized routine names rejected (case + whitespace collapsed).
        let dup = RoutinesSet {
            routines: vec![
                base("Weekly  Report", vec![RoutineStep::plan()]),
                base(" weekly report ", vec![RoutineStep::plan()]),
            ],
        };
        assert!(dup.validate().is_err());
    }
}
