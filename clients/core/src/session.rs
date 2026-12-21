//! One client session with the brain: send frames and element tables, run the
//! brain's commands through the mode gate, answer confirmations and queries.
//!
//! Defaults are the safe ones: dry-run mode (plan, post nothing), full-screen
//! capture unless the user picks Private mode, confirmations denied by a
//! client without UI, Esc twice stops everything.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{Value, json};

use crate::backend::{AxAction, Backends, FrameHold};
use crate::lines::{self, Line};
use crate::media::{self, MediaKind};
use crate::owner;
use crate::plan::{self, Mapping};
use crate::privacy::{self, CaptureScope, FrameGuard, TargetBinding};
use crate::protocol::*;
use crate::safety::{self, ConfirmPolicy, Decision, InputArbiter, PointerTolerance, UserEvent};
use crate::transport::{Incoming, Transport};

/// Decision returned by a [`ConfirmHandler`] when `confirm.request` arrives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmDecision {
    /// Reply immediately on the wire with `approved`.
    Respond(bool),
    /// Confirmation is pending in an interactive UI (e.g. countdown pill);
    /// the caller will later call [`Client::send_confirm_reply`].
    Pending,
}

/// Interactive handler for `confirm.request` events.
///
/// `effective_wait_s` is already capped against [`ClientConfig::confirm_countdown_s`]
/// via [`confirm_wait`].
pub trait ConfirmHandler {
    fn on_confirm(&mut self, request: &ConfirmRequest, effective_wait_s: f64) -> ConfirmDecision;
}

impl<F> ConfirmHandler for F
where
    F: FnMut(&ConfirmRequest, f64) -> ConfirmDecision,
{
    fn on_confirm(&mut self, request: &ConfirmRequest, effective_wait_s: f64) -> ConfirmDecision {
        self(request, effective_wait_s)
    }
}

/// Observer receiving decoded brain events and incoming `voice_out` binary audio.
/// Every method defaults to a no-op so callers only implement what they consume.
pub trait SessionObserver {
    fn on_session_created(&mut self, _created: &SessionCreated) {}
    fn on_label_updated(&mut self, _label: &LabelUpdated) {}
    fn on_safety_started(&mut self, _event: &SafetyEvent) {}
    fn on_safety_finished(&mut self, _event: &SafetyEvent) {}
    fn on_confirm_request(&mut self, _request: &ConfirmRequest, _effective_wait_s: f64) {}
    fn on_ink_draw(&mut self, _draw: &InkDraw) {}
    fn on_say(&mut self, _say: &Say) {}
    fn on_task_updated(&mut self, _task: &TaskUpdated) {}
    fn on_clock_report(&mut self, _report: &ClockReport) {}
    fn on_live_state(&mut self, _state: &LiveState) {}
    fn on_live_transcript(&mut self, _transcript: &LiveTranscript) {}
    fn on_live_activity(&mut self, _activity: &LiveActivity) {}
    fn on_voice_out(&mut self, _ts: f64, _seq: u32, _pcm16le: &[u8]) {}
    fn on_error(&mut self, _error: &ErrorEvent) {}
    /// A frame hold started or changed (`Some`), or frames flow again (`None`).
    fn on_frames_held(&mut self, _hold: Option<&FrameHold>) {}
}

#[derive(Debug, Clone)]
pub struct ClientConfig {
    /// `client` in session.create, e.g. "freefall-windows/0.2".
    pub client_name: String,
    pub mode: Mode,
    pub scope: CaptureScope,
    pub drive_consent: bool,
    pub confirm: ConfirmPolicy,
    /// `confirmations` in session.create (`true` = default; `false` = ask only for quit/close).
    pub confirmations: bool,
    /// Cap (seconds) for confirmation countdown pills; mirrors macOS `confirmCountdown`.
    pub confirm_countdown_s: f64,
    /// `app_notes` in session.create (`true` = default; `false` = never send per-app notes).
    pub app_notes: bool,
    /// Dynamic capabilities advertised in `session.create`. `None` uses the legacy
    /// minimal set (`ax.query`, plus `ax.elements` when bound to a target app).
    pub capabilities: Option<Capabilities>,
    /// Takeover pointer-drift filter (effective in Drive and Dry-run; Background keeps Standard).
    pub pointer_tolerance: PointerTolerance,
    /// `platform` in session.create (macos, windows, linux): the brain plans
    /// ctrl shortcuts on Windows and Linux. From the client name by default.
    pub platform: Option<String>,
    /// The token the launcher started the brain with. Set: `start` sends
    /// the owner proof and fails unless the brain proves the same token, so
    /// nothing is captured for a program that only holds the port.
    pub owner_token: Option<String>,
}

impl ClientConfig {
    pub fn new(client_name: &str) -> Self {
        ClientConfig {
            client_name: client_name.to_string(),
            mode: Mode::DryRun,
            scope: CaptureScope::FullScreen { display: 1 },
            drive_consent: false,
            confirm: ConfirmPolicy::Deny,
            confirmations: true,
            confirm_countdown_s: DEFAULT_CONFIRM_WAIT_CAP_S,
            app_notes: true,
            capabilities: None,
            pointer_tolerance: PointerTolerance::Standard,
            platform: platform_of(client_name).map(str::to_string),
            owner_token: None,
        }
    }

    /// Configure `Mode::Drive` with explicit desktop-app consent.
    pub fn with_drive_consent(mut self, consent: bool) -> Self {
        self.drive_consent = consent;
        if consent {
            self.mode = Mode::Drive;
        }
        self
    }
}

/// `start` with an owner token, when the brain did not prove it holds it.
pub const NOT_OURS: &str = "brain not verified: the program at the brain's address did not prove it is the brain \
     this launch started, so nothing was sent. Another program may hold the port; close Freefall and start it again";

/// The brain's close reason when it serves only the app that started it
/// (in the brain's server/__init__.py).
const OWNER_ONLY_REASON: &str = "serves only the app that started it";

/// Said instead of a bare close when another Freefall's brain holds the port.
pub const ANOTHER_FREEFALL: &str = "another Freefall is running, and its brain serves only the Freefall that started it, \
     so this run sent nothing. Close that Freefall first (on Windows, the \"Freefall brain\" window on the taskbar), \
     then start Freefall again";

fn closed(reason: Option<String>) -> String {
    match reason {
        Some(r) => format!("brain closed the session: {r}"),
        None => "brain closed the session".into(),
    }
}

/// A session refused because another Freefall started the brain gets the
/// plain words; any other error stays as it is.
fn another_freefall(error: String) -> String {
    if error.contains(OWNER_ONLY_REASON) {
        ANOTHER_FREEFALL.into()
    } else {
        error
    }
}

/// Drains the user's input since the last call (the OS monitor).
pub type UserMonitor = Box<dyn FnMut() -> Vec<UserEvent>>;
/// Drains user input with optional pointer coordinates (for [`PointerTolerance::Assistive`]).
pub type PositionedUserMonitor = Box<dyn FnMut() -> Vec<(UserEvent, Option<Point>)>>;

const KEEP_FRAMES: usize = 16;
const KEEP_TABLES: usize = 8;

/// `open` and `copy` in guide mode (the Swift `OpenTarget` refusal).
pub const GUIDE_REFUSAL: &str = "guide_mode: Guide never acts; point, circle or say instead";

const POINTER_REFUSAL_HINT: &str =
    "Background pointer input refused. Check that the requested point is inside the target window and unobstructed.";
const KEYBOARD_REFUSAL_HINT: &str = "Background keyboard/text input refused. Check that the target window is still open and the intended field is selected.";

struct InputRefusal {
    cmd_id: String,
    hint: &'static str,
}

/// Only attribute refusals when the plan identifies exactly one input family.
fn refusal_hint(events: &[plan::PlannedEvent]) -> Option<&'static str> {
    let (mut pointer, mut keys) = (false, false);
    for e in events {
        match e {
            plan::PlannedEvent::MouseMove { .. }
            | plan::PlannedEvent::MouseDown { .. }
            | plan::PlannedEvent::MouseUp { .. }
            | plan::PlannedEvent::Scroll { .. } => pointer = true,
            plan::PlannedEvent::KeyDown { .. }
            | plan::PlannedEvent::KeyUp { .. }
            | plan::PlannedEvent::Unicode { .. } => keys = true,
            plan::PlannedEvent::Sleep { .. } => {}
        }
    }
    match (pointer, keys) {
        (true, false) => Some(POINTER_REFUSAL_HINT),
        (false, true) => Some(KEYBOARD_REFUSAL_HINT),
        _ => None,
    }
}

pub struct Client<T: Transport> {
    pub cfg: ClientConfig,
    t: T,
    b: Backends,
    started: Instant,
    ids: u64,
    pub session: Option<String>,
    seq: u32,
    audio_seq: u32,
    frames: VecDeque<(u32, Mapping)>,
    last_sent_state: Option<ClientState>,
    guard: FrameGuard,
    tables: VecDeque<(String, Vec<AxElement>)>,
    last_table: Option<(Vec<AxElement>, [u32; 2])>,
    table_serial: u32,
    arbiter: InputArbiter,
    /// Commands not finished yet, the running one first.
    queue: VecDeque<WireCommand>,
    /// When the `wait` at the front of the queue is over.
    wake: Option<Instant>,
    /// Results not sent yet.
    finished: Vec<CommandResult>,
    stopped: bool,
    /// True once the brain proved the configured `owner_token` (or when no token was configured).
    brain_verified: bool,
    /// The OS user-input monitor (low-level hooks on Windows), polled between
    /// brain messages and before every command, so takeover and Esc twice
    /// fire while a batch runs.
    monitor: Option<UserMonitor>,
    positioned_monitor: Option<PositionedUserMonitor>,
    confirm_handler: Option<Box<dyn ConfirmHandler>>,
    observer: Option<Box<dyn SessionObserver>>,
    pending_confirms: Vec<String>,
    /// Local-only notes (never sent to the brain or a model).
    pub log: Vec<String>,
    pub said: Vec<String>,
    pub labels: Vec<String>,
    pub results: Vec<CommandResult>,
    /// Local Windows diagnostics, kept separate from the session log and wire results.
    refusals: Vec<InputRefusal>,
    /// The frame hold in force and when it began (session clock).
    frame_hold: Option<(FrameHold, f64)>,
}

impl<T: Transport> Client<T> {
    pub fn new(cfg: ClientConfig, t: T, b: Backends) -> Self {
        let guard = FrameGuard::new(&cfg.scope);
        let arbiter = InputArbiter::with_tolerance(cfg.pointer_tolerance.effective_for(cfg.mode));
        Client {
            cfg,
            t,
            b,
            started: Instant::now(),
            ids: 0,
            session: None,
            seq: 0,
            audio_seq: 0,
            frames: VecDeque::new(),
            last_sent_state: None,
            guard,
            tables: VecDeque::new(),
            last_table: None,
            table_serial: 0,
            arbiter,
            queue: VecDeque::new(),
            wake: None,
            finished: Vec::new(),
            stopped: false,
            brain_verified: false,
            monitor: None,
            positioned_monitor: None,
            confirm_handler: None,
            observer: None,
            pending_confirms: Vec::new(),
            log: Vec::new(),
            said: Vec::new(),
            labels: Vec::new(),
            results: Vec::new(),
            refusals: Vec::new(),
            frame_hold: None,
        }
    }

    pub fn set_confirm_handler(&mut self, handler: Box<dyn ConfirmHandler>) {
        self.confirm_handler = Some(handler);
    }

    pub fn clear_confirm_handler(&mut self) {
        self.confirm_handler = None;
    }

    pub fn set_observer(&mut self, observer: Box<dyn SessionObserver>) {
        self.observer = Some(observer);
    }

    pub fn clear_observer(&mut self) {
        self.observer = None;
    }

    pub fn set_pointer_tolerance(&mut self, tolerance: PointerTolerance) {
        self.cfg.pointer_tolerance = tolerance;
        self.arbiter.apply(tolerance.effective_for(self.cfg.mode));
    }

    pub fn pending_confirms(&self) -> &[String] {
        &self.pending_confirms
    }

    /// Clear stopped/kill-switch state when starting a fresh user request or Live session.
    pub fn resume_input(&mut self) {
        self.stopped = false;
        self.arbiter.kill.reset();
    }

    pub fn now(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    pub fn stopped(&self) -> bool {
        self.stopped
    }

    fn may_talk(&self) -> bool {
        self.brain_verified || self.cfg.owner_token.is_none()
    }

    fn send_raw(&mut self, kind: &str, data: &impl Serialize) -> Result<(), String> {
        self.ids += 1;
        let text = encode(kind, self.session.as_deref(), self.now(), self.ids, data);
        self.t.send_text(text)
    }

    fn send(&mut self, kind: &str, data: &impl Serialize) -> Result<(), String> {
        if !self.may_talk() {
            return Err(NOT_OURS.into());
        }
        self.send_raw(kind, data)
    }

    fn binding(&self) -> Option<TargetBinding> {
        self.cfg.scope.binding()
    }

    /// Drawings can fall back to the newest frame; input still requires an exact match.
    pub fn mapping_for_seq(&self, seq: Option<u32>) -> Option<Mapping> {
        seq.and_then(|seq| self.frames.iter().find(|(s, _)| *s == seq))
            .or_else(|| self.frames.back())
            .map(|(_, m)| *m)
    }

    /// Send `session.create` and wait for `session.created`.
    pub fn start(&mut self, timeout: Duration) -> Result<SessionCreated, String> {
        let mut modes = vec![Mode::DryRun];
        if self.cfg.mode != Mode::DryRun {
            modes.push(self.cfg.mode);
        }
        let (target_app, capture) = match &self.cfg.scope {
            CaptureScope::Private { name, .. } => (Some(name.clone()), Capture::App),
            CaptureScope::FullScreen { .. } => (None, Capture::Screen),
        };
        let capabilities = match self.cfg.capabilities {
            Some(mut caps) => {
                // Private mode frames never include the drawing overlay (spec §1.2).
                if target_app.is_some() {
                    caps.draw_visible = false;
                }
                caps.to_wire()
            }
            None => Capabilities::minimal(target_app.is_some()).to_wire(),
        };
        // The brain uses the first display until the frame metadata arrives.
        let mut displays = self.b.capture.displays();
        if self.cfg.platform.as_deref() == Some("windows")
            && let CaptureScope::Private { display, .. } = self.cfg.scope
            && let Some(index) = displays.iter().position(|d| d.id == display)
        {
            displays[..=index].rotate_right(1);
        }
        let mut create = SessionCreate {
            client: self.cfg.client_name.clone(),
            displays,
            modes,
            mode: self.cfg.mode,
            input_backend: if self.cfg.mode.posts_nothing() {
                "dry-run".into()
            } else {
                self.b.input.name().into()
            },
            target_app,
            capabilities,
            drive_consent: (self.cfg.mode == Mode::Drive).then_some(self.cfg.drive_consent),
            capture: Some(capture),
            confirmations: (!self.cfg.confirmations).then_some(false),
            platform: self.cfg.platform.clone(),
            app_notes: (!self.cfg.app_notes).then_some(false),
            owner_nonce: None,
            owner_proof: None,
        };
        let mut expected = None;
        if let Some(token) = &self.cfg.owner_token {
            self.brain_verified = false;
            let nonce = owner::random_hex()?;
            create.owner_proof = Some(owner::proof(token, owner::Role::App, &nonce));
            expected = Some(owner::proof(token, owner::Role::Brain, &nonce));
            create.owner_nonce = Some(nonce);
        }
        self.send_raw(ev::SESSION_CREATE, &create)?;
        let deadline = Instant::now() + timeout;
        let Some(expected) = expected else {
            self.brain_verified = true;
            while Instant::now() < deadline {
                let event = self.pump(deadline - Instant::now()).map_err(another_freefall)?;
                if let Some(BrainEvent::SessionCreated(c)) = event {
                    return Ok(c);
                }
            }
            return Err("no session.created from the brain".into());
        };
        // Until the brain proves the token, nothing it sends is acted on:
        // only session.created is read and every other event is dropped (no
        // command runs, no element table or confirmation reply goes out), as
        // in the Mac app. A brain started with a token closes a session that
        // does not prove it; one that does not answer is no more ours.
        while Instant::now() < deadline {
            let text = match self.t.recv(deadline - Instant::now()) {
                Ok(None) | Ok(Some(Incoming::Binary(_))) => continue,
                Ok(Some(Incoming::Text(t))) => t,
                Ok(Some(Incoming::Closed)) => {
                    let why = closed(self.t.close_reason());
                    return Err(another_freefall(format!("{NOT_OURS} ({why})")));
                }
                Err(e) => return Err(format!("{NOT_OURS} ({e})")),
            };
            let Ok(BrainEvent::SessionCreated(c)) = BrainEvent::parse(&text) else {
                continue;
            };
            if !c.owner_proof.as_deref().is_some_and(|p| owner::matches(p, &expected)) {
                return Err(NOT_OURS.into());
            }
            self.brain_verified = true;
            self.handle(&BrainEvent::SessionCreated(c.clone()))?;
            return Ok(c);
        }
        Err(format!("{NOT_OURS} (no session.created from the brain)"))
    }

    pub fn send_text(&mut self, text: &str) -> Result<(), String> {
        self.send_text_append(&InputTextAppend::new(text))
    }

    pub fn send_text_append(&mut self, payload: &InputTextAppend) -> Result<(), String> {
        self.send(ev::INPUT_TEXT_APPEND, payload)
    }

    /// Send one 24 kHz mono PCM16LE audio chunk (`kind = 2`). Returns the assigned `seq`.
    pub fn send_audio_chunk(&mut self, pcm16le: &[u8]) -> Result<u32, String> {
        if !self.may_talk() {
            return Err(NOT_OURS.into());
        }
        self.audio_seq = self.audio_seq.wrapping_add(1);
        let seq = self.audio_seq;
        self.t
            .send_binary(media::encode(MediaKind::AudioIn, self.now(), seq, pcm16le))?;
        Ok(seq)
    }

    /// Signal end of push-to-talk speech, optionally carrying global pointer coordinates
    /// so instant spoken commands ("click") land where the cursor was on release.
    pub fn send_audio_end(&mut self, pointer: Option<Point>) -> Result<(), String> {
        let payload = match pointer {
            Some(p) => InputAudioEnd::at_pointer(p.x, p.y),
            None => InputAudioEnd::empty(),
        };
        self.send(ev::INPUT_AUDIO_END, &payload)
    }

    pub fn send_draw_event(&mut self, event: &DrawEvent) -> Result<(), String> {
        self.send(ev::DRAW_EVENT, event)
    }

    pub fn send_live_start(&mut self, provider: Option<&str>, speak: Option<bool>) -> Result<(), String> {
        if !self.may_talk() {
            return Err(NOT_OURS.into());
        }
        self.resume_input();
        let payload = LiveStart {
            provider: provider.map(str::to_string),
            speak,
        };
        self.send(ev::LIVE_START, &payload)
    }

    pub fn send_live_stop(&mut self) -> Result<(), String> {
        self.send(ev::LIVE_STOP, &LiveStop::default())
    }

    /// Send local memory context (capped at [`MAX_MEMORY_CHARS`] Unicode scalars; empty clears).
    pub fn send_memory_set(&mut self, text: &str) -> Result<(), String> {
        self.send(ev::MEMORY_SET, &MemorySet::capped(text))
    }

    /// Replace the session's in-memory routine catalog (validated against schema caps).
    pub fn send_routines_set(&mut self, routines: Vec<Routine>) -> Result<(), String> {
        let payload = RoutinesSet { routines };
        payload.validate()?;
        self.send(ev::ROUTINES_SET, &payload)
    }

    /// Sanitize and send `answer.insert`. Returns `Ok(false)` if nothing remains to insert.
    pub fn send_answer_insert(&mut self, text: &str) -> Result<bool, String> {
        if !self.may_talk() {
            return Err(NOT_OURS.into());
        }
        let Some(payload) = AnswerInsert::sanitized(text) else {
            return Ok(false);
        };
        self.resume_input();
        self.send(ev::ANSWER_INSERT, &payload)?;
        Ok(true)
    }

    pub fn send_task_activate(&mut self, task_id: impl Into<TaskId>) -> Result<(), String> {
        self.send(ev::TASK_ACTIVATE, &TaskAction::new(task_id))
    }

    pub fn send_task_dismiss(&mut self, task_id: impl Into<TaskId>) -> Result<(), String> {
        self.send(ev::TASK_DISMISS, &TaskAction::new(task_id))
    }

    pub fn send_task_finish(&mut self, task_id: impl Into<TaskId>) -> Result<(), String> {
        self.send(ev::TASK_FINISH, &TaskAction::new(task_id))
    }

    /// Reply to a pending `confirm.request`. Fails closed (`approved = false`) if stopped.
    pub fn send_confirm_reply(&mut self, confirm_id: &str, approved: bool) -> Result<(), String> {
        self.pending_confirms.retain(|id| id != confirm_id);
        let effective = approved && !self.stopped;
        self.send(ev::CONFIRM_REPLY, &ConfirmReply::new(confirm_id, effective))
    }

    /// Capture and send one frame if the scope allows it, then the target's
    /// element table (Private mode). Returns whether a frame was sent.
    pub fn capture_once(&mut self) -> Result<bool, String> {
        if !self.may_talk() {
            return Err(NOT_OURS.into());
        }
        if self.stopped || self.guard.tripped().is_some() {
            return Ok(false);
        }
        // Live layout first (#748): bounds, windows and input must agree
        // with the OS right now, not with startup coordinates.
        self.b.capture.refresh();
        let display = self.cfg.scope.display();
        let bounds = self.b.capture.display_bounds(display).ok_or("unknown display")?;
        let windows = self.b.capture.windows();
        let plan = match privacy::plan_capture(&self.cfg.scope, bounds, &windows) {
            Ok(p) => p,
            Err(why) => {
                self.log.push(format!("no frame: {why:?}"));
                return Ok(false);
            }
        };
        // Commands run in this same loop, so every input acknowledged so far
        // was posted before this instant and none during the grab.
        let captured = self.now();
        // Fail closed before any pixel is read: a focused password field (or
        // one that cannot be verified) holds the frame.
        let hold = self.b.capture.hold(display, &plan);
        let held = hold.is_some();
        self.note_hold(hold)?;
        if held {
            return Ok(false);
        }
        let frame = self.b.capture.grab(display, &plan)?;
        if !self.guard.allow(frame.owner, self.b.probe.as_ref()) {
            self.log
                .push(format!("capture stopped: {}", self.guard.tripped().unwrap_or("guard")));
            return Ok(false);
        }
        self.seq += 1;
        let seq = self.seq;
        let size = [frame.width, frame.height];
        self.t
            .send_binary(media::encode(MediaKind::ScreenFrame, self.now(), seq, &frame.jpeg))?;
        let private = plan.keep.is_some();
        let meta = FrameMeta {
            seq,
            width: frame.width,
            height: frame.height,
            display,
            scale: frame.width as f64 / plan.region[2],
            changed_rect: None,
            region: private.then_some(plan.region),
            windows: plan.windows,
            captured: Some(captured),
        };
        self.send(ev::FRAME_META, &meta)?;
        self.frames.push_back((
            seq,
            Mapping {
                region: plan.region,
                frame: size,
            },
        ));
        while self.frames.len() > KEEP_FRAMES {
            self.frames.pop_front();
        }
        if let Some(target) = self.binding() {
            self.send_table(target, seq, plan.region, size)?;
        }
        Ok(true)
    }

    fn send_table(&mut self, target: TargetBinding, seq: u32, region: [f64; 4], size: [u32; 2]) -> Result<(), String> {
        let tree = self.b.ax.tree(target, region, size)?;
        let (elements, truncated) = privacy::element_table(&tree, target, size);
        if self.last_table.as_ref() == Some(&(elements.clone(), size))
            && let Some((table, _)) = self.tables.back()
        {
            let table = table.clone();
            return self.send(
                ev::AX_ELEMENTS,
                &AxElements {
                    table,
                    frame_seq: seq,
                    frame: size,
                    elements: None,
                    truncated: None,
                    unchanged: Some(true),
                },
            );
        }
        self.table_serial += 1;
        let table = format!("t{}", self.table_serial);
        self.tables.push_back((table.clone(), elements.clone()));
        while self.tables.len() > KEEP_TABLES {
            self.tables.pop_front();
        }
        self.last_table = Some((elements.clone(), size));
        self.send(
            ev::AX_ELEMENTS,
            &AxElements {
                table,
                frame_seq: seq,
                frame: size,
                elements: Some(elements),
                truncated: truncated.then_some(true),
                unchanged: None,
            },
        )
    }

    fn advance_wait(&mut self) -> Result<(), String> {
        if !self.stopped && self.wake.is_some_and(|w| Instant::now() >= w) {
            self.run_queue()?;
        }
        Ok(())
    }

    /// Receive and handle at most one message, and carry on after a `wait`
    /// that is over. Returns early when a `wait` ends before `timeout`.
    pub fn pump(&mut self, timeout: Duration) -> Result<Option<BrainEvent>, String> {
        if !self.may_talk() {
            return Err(NOT_OURS.into());
        }
        let left = |t: Instant| t.saturating_duration_since(Instant::now());
        let timeout = self.wake.map_or(timeout, |t| timeout.min(left(t)));
        let text = match self.t.recv(timeout)? {
            // Only when nothing has arrived: a stop already sent comes first.
            None => return self.run_queue().map(|_| None),
            Some(Incoming::Binary(bytes)) => {
                if let Ok((MediaKind::VoiceOut, ts, seq, pcm)) = media::decode(&bytes)
                    && !self.stopped
                    && let Some(obs) = self.observer.as_mut()
                {
                    obs.on_voice_out(ts, seq, pcm);
                }
                self.advance_wait()?;
                return Ok(None);
            }
            Some(Incoming::Closed) => return Err(closed(self.t.close_reason())),
            Some(Incoming::Text(t)) => t,
        };
        let event = BrainEvent::parse(&text)?;
        self.handle(&event)?;
        self.advance_wait()?;
        Ok(Some(event))
    }

    fn handle(&mut self, event: &BrainEvent) -> Result<(), String> {
        match event {
            BrainEvent::SessionCreated(c) => {
                self.session = Some(c.session.clone());
                if let Some(obs) = self.observer.as_mut() {
                    obs.on_session_created(c);
                }
            }
            BrainEvent::Label(l) => {
                if matches!(l.label.as_str(), "Paused" | "Listening") {
                    // The task ended. As on macOS, what is left never runs and
                    // nothing stays held; the brain forgets its holds here too.
                    self.queue.clear();
                    self.wake = None;
                    self.pending_confirms.clear();
                    self.release_input();
                }
                self.labels.push(l.label.clone());
                if let Some(obs) = self.observer.as_mut() {
                    obs.on_label_updated(l);
                }
            }
            BrainEvent::Say(s) => {
                self.said.push(s.text.clone());
                if let Some(obs) = self.observer.as_mut() {
                    obs.on_say(s);
                }
            }
            BrainEvent::Error(e) => {
                self.log.push(format!("brain error {}: {}", e.code, e.message));
                if let Some(obs) = self.observer.as_mut() {
                    obs.on_error(e);
                }
            }
            BrainEvent::Commands(c) => {
                self.queue.extend(c.cmds.iter().cloned());
                self.run_queue()?;
            }
            BrainEvent::SafetyStarted(s) => {
                if let Some(obs) = self.observer.as_mut() {
                    obs.on_safety_started(s);
                }
            }
            BrainEvent::SafetyFinished(s) => {
                if let Some(obs) = self.observer.as_mut() {
                    obs.on_safety_finished(s);
                }
            }
            BrainEvent::ConfirmRequest(r) => {
                let wait_s = r.effective_wait(self.cfg.confirm_countdown_s);
                if !self.stopped
                    && let Some(obs) = self.observer.as_mut()
                {
                    obs.on_confirm_request(r, wait_s);
                }
                let decision = if self.stopped {
                    ConfirmDecision::Respond(false)
                } else if let Some(handler) = self.confirm_handler.as_mut() {
                    handler.on_confirm(r, wait_s)
                } else {
                    ConfirmDecision::Respond(self.cfg.confirm == ConfirmPolicy::Approve && !self.stopped)
                };
                match decision {
                    ConfirmDecision::Respond(approved) => {
                        self.log.push(format!("confirm {:?}: {}", approved, r.summary));
                        self.send(
                            ev::CONFIRM_REPLY,
                            &ConfirmReply {
                                confirm_id: r.confirm_id.clone(),
                                approved,
                            },
                        )?;
                    }
                    ConfirmDecision::Pending => {
                        self.pending_confirms.push(r.confirm_id.clone());
                        self.log.push(format!("confirm pending ({wait_s:.1}s): {}", r.summary));
                    }
                }
            }
            BrainEvent::InkDraw(i) => {
                if let Some(obs) = self.observer.as_mut() {
                    obs.on_ink_draw(i);
                }
            }
            BrainEvent::TaskUpdated(t) => {
                if let Some(obs) = self.observer.as_mut() {
                    obs.on_task_updated(t);
                }
            }
            BrainEvent::ClockReport(r) => {
                if let Some(obs) = self.observer.as_mut() {
                    obs.on_clock_report(r);
                }
            }
            BrainEvent::LiveState(l) => {
                if let Some(obs) = self.observer.as_mut() {
                    obs.on_live_state(l);
                }
            }
            BrainEvent::LiveTranscript(t) => {
                if let Some(obs) = self.observer.as_mut() {
                    obs.on_live_transcript(t);
                }
            }
            BrainEvent::LiveActivity(a) => {
                if let Some(obs) = self.observer.as_mut() {
                    obs.on_live_activity(a);
                }
            }
            BrainEvent::AxQuery(q) => {
                let mapping = self.mapping_for_seq(None);
                let (app, elements) = match (&self.cfg.scope, mapping) {
                    // A query can never override a Private session's binding.
                    (
                        CaptureScope::Private {
                            binding: target, name, ..
                        },
                        Some(m),
                    ) => {
                        let target = *target;
                        let tree = self.b.ax.tree(target, m.region, m.frame)?;
                        (Some(name.clone()), privacy::element_table(&tree, target, m.frame).0)
                    }
                    (CaptureScope::Private { name, .. }, None) => (Some(name.clone()), Vec::new()),
                    (CaptureScope::FullScreen { .. }, Some(m)) => {
                        self.b.ax.query_unbound(q.app.as_deref(), m.region, m.frame)?
                    }
                    (CaptureScope::FullScreen { .. }, None) => (None, Vec::new()),
                };
                self.send(
                    ev::AX_RESULT,
                    &AxResult {
                        query_id: q.query_id.clone(),
                        app,
                        elements,
                        windows: None,
                        frame: mapping.map(|m| m.frame),
                    },
                )?;
            }
        }
        Ok(())
    }

    /// Run queued commands up to a `wait` that is not over, and send their
    /// results. It never sleeps: frames, queries and stop go on meanwhile.
    fn run_queue(&mut self) -> Result<(), String> {
        while let Some(c) = self.queue.front().cloned() {
            // The user moves first: a takeover or Esc twice since the last
            // command NACKs the rest, which then never run.
            if self.poll_user()? != Decision::Ignore {
                break;
            }
            if let Ok(Line::Wait { ms }) = lines::parse(&c.line)
                && !self.stopped
            {
                let now = Instant::now();
                if now < *self.wake.get_or_insert(now + Duration::from_millis(ms)) {
                    break;
                }
                self.wake = None;
            }
            let result = self.execute(&c);
            self.finished.push(result);
            self.queue.pop_front();
        }
        self.send_results()
    }

    fn send_results(&mut self) -> Result<(), String> {
        if self.finished.is_empty() {
            return Ok(());
        }
        let results = std::mem::take(&mut self.finished);
        self.results.extend(results.iter().cloned());
        self.send(ev::COMMAND_RESULTS, &CommandResults { results })
    }

    fn execute(&mut self, c: &WireCommand) -> CommandResult {
        let outcome = self.run(c);
        let at = self.now();
        match outcome {
            Ok(observed) => CommandResult {
                cmd_id: c.cmd_id.clone(),
                ok: true,
                at,
                error: None,
                observed: Some(observed),
            },
            Err(error) => CommandResult {
                cmd_id: c.cmd_id.clone(),
                ok: false,
                at,
                error: Some(error),
                observed: None,
            },
        }
    }

    fn run(&mut self, c: &WireCommand) -> Result<Value, String> {
        // Every command, whatever it is, ends the one-shot state of the one
        // before it (a verified select-all serves only the next line).
        self.b.input.begin_command();
        if self.stopped {
            return Err("bad_command: stopped by the user".into());
        }
        let line = lines::parse(&c.line).map_err(|e| format!("bad_command: {e}"))?;
        if !line.posts_input() {
            let via = match &line {
                Line::NoInput { verb } if lines::is_draw_verb(verb) => "overlay",
                _ => "noop",
            };
            return Ok(json!({ "via": via }));
        }
        let target = self.binding();
        if self.cfg.mode == Mode::Guide && matches!(line, Line::Open { .. } | Line::Copy { .. }) {
            return Err(GUIDE_REFUSAL.into());
        }
        let has_background_target =
            target.is_some() || (!line.is_element() && self.b.input.supports_unbound_background());
        safety::check_mode(self.cfg.mode, c.mode, self.cfg.drive_consent, has_background_target)?;
        if line.is_element() {
            return self.run_element(c, &line);
        }
        if matches!(&line, Line::Release { key } if key == "all") {
            if self.cfg.mode == Mode::DryRun {
                return Ok(json!({ "via": "dry-run", "planned": ["release all"] }));
            }
            // The brain's own `release all` ends a drag where the pointer is.
            let released = self.release(false);
            return Ok(json!({ "via": "hid-events", "released": released }));
        }
        if let Line::Open { target } = &line {
            // The backend resolves and launches (or plans, in dry-run); the
            // default one keeps a Private session on its own app.
            let private = match &self.cfg.scope {
                CaptureScope::Private { name, .. } => Some(name.as_str()),
                CaptureScope::FullScreen { .. } => None,
            };
            return self.b.input.open(target, self.cfg.mode, private);
        }
        if let Line::Copy { .. } = &line {
            let image = c.image.as_ref().ok_or("bad_command: copy came without a picture")?;
            return self.b.input.copy(image, self.cfg.mode);
        }
        let seq = c.frame_seq.or(c.seq).ok_or("no_frame_mapping")?;
        let mapping = self
            .frames
            .iter()
            .find(|(s, _)| *s == seq)
            .map(|(_, m)| *m)
            .ok_or("no_frame_mapping")?;
        let events = plan::plan(&line, &mapping)?;
        if self.cfg.mode == Mode::DryRun {
            let planned: Vec<String> = events.iter().map(ToString::to_string).collect();
            return Ok(json!({ "via": "dry-run", "planned": planned }));
        }
        match self.b.input.post(&events, self.cfg.mode, target) {
            Ok(via) => Ok(json!({ "via": via })),
            Err(e) => {
                // Part of the events may have gone out: let go of anything
                // the agent still holds before reporting the failure.
                let released = self.release_input();
                if !released.is_empty() {
                    self.log.push(format!("released after a failed post: {released:?}"));
                }
                if self.cfg.platform.as_deref() == Some("windows")
                    && self.cfg.mode == Mode::Background
                    && e == "off_target_window"
                    && let Some(hint) = refusal_hint(&events)
                {
                    self.refusals.push(InputRefusal {
                        cmd_id: c.cmd_id.clone(),
                        hint,
                    });
                }
                Err(e)
            }
        }
    }

    /// Let go of every key and button the agent holds (drive mode), as a stop
    /// does: a held mouse button goes back to where it went down first.
    /// Returns the names released; a failure is logged, never fatal.
    pub fn release_input(&mut self) -> Vec<String> {
        self.release(true)
    }

    fn release(&mut self, back: bool) -> Vec<String> {
        if self.cfg.mode.posts_nothing() {
            return Vec::new();
        }
        let res = if back {
            self.b.input.let_go()
        } else {
            self.b.input.release_all()
        };
        match res {
            Ok(names) => names,
            Err(e) => {
                self.log.push(format!("release failed: {e}"));
                Vec::new()
            }
        }
    }

    /// The OS user-input monitor, polled between brain messages and before
    /// every command.
    pub fn set_user_monitor(&mut self, monitor: UserMonitor) {
        self.monitor = Some(monitor);
    }

    /// User-input monitor that also reports pointer coordinates for [`PointerTolerance::Assistive`].
    pub fn set_positioned_user_monitor(&mut self, monitor: PositionedUserMonitor) {
        self.positioned_monitor = Some(monitor);
    }

    /// Feed everything the user did since the last poll to the session.
    /// Returns the strongest decision (KillAll over Interrupt over Ignore).
    pub fn poll_user(&mut self) -> Result<Decision, String> {
        let mut strongest = Decision::Ignore;
        if let Some(m) = self.monitor.as_mut() {
            let events = m();
            for e in events {
                match self.on_user_event(e)? {
                    Decision::KillAll => strongest = Decision::KillAll,
                    Decision::Interrupt if strongest == Decision::Ignore => strongest = Decision::Interrupt,
                    _ => {}
                }
            }
        }
        if let Some(m) = self.positioned_monitor.as_mut() {
            let events = m();
            for (e, pos) in events {
                match self.on_user_event_at(e, pos)? {
                    Decision::KillAll => strongest = Decision::KillAll,
                    Decision::Interrupt if strongest == Decision::Ignore => strongest = Decision::Interrupt,
                    _ => {}
                }
            }
        }
        Ok(strongest)
    }

    /// Record this cycle's hold decision. A hold that starts, changes reason
    /// or ends is logged locally, told to the observer and, when the input
    /// backend knows the pointer, sent as `client.state` right away so the
    /// brain waits instead of reading a stale frame.
    fn note_hold(&mut self, hold: Option<FrameHold>) -> Result<(), String> {
        let changed = match (&self.frame_hold, &hold) {
            (None, None) => false,
            (Some((old, _)), Some(new)) => old.reason != new.reason,
            _ => true,
        };
        if !changed {
            return Ok(());
        }
        match &hold {
            Some(h) => self.log.push(format!("frame held: {}", h.reason)),
            None => self.log.push("frames flow again".into()),
        }
        let now = self.now();
        self.frame_hold = hold.map(|h| (h, now));
        if let Some(obs) = self.observer.as_mut() {
            obs.on_frames_held(self.frame_hold.as_ref().map(|(h, _)| h));
        }
        if let Some(pointer) = self.b.input.pointer() {
            let mut state = ClientState::new(self.b.input.held(), None, pointer);
            state.drive_consent = (self.cfg.mode == Mode::Drive).then_some(self.cfg.drive_consent);
            self.send_client_state(&state)?;
        }
        Ok(())
    }

    /// The frame hold in force: its `frames_held` reason and when it began.
    pub fn frames_held(&self) -> Option<(&str, f64)> {
        self.frame_hold.as_ref().map(|(h, since)| (h.reason.as_str(), *since))
    }

    /// Password fields the capture backend last saw, in global points (for
    /// the drawing board's `draw_secure_field` check).
    pub fn password_rects(&self) -> Vec<[f64; 4]> {
        self.b.capture.password_rects()
    }

    fn run_element(&mut self, c: &WireCommand, line: &Line) -> Result<Value, String> {
        let target = self.binding().ok_or("no_target_app")?;
        let r = c.element.as_ref().ok_or("bad_command: element line without a table")?;
        let n = match line {
            Line::PressElement { n } | Line::TypeElement { n, .. } | Line::FocusElement { n } => *n,
            _ => unreachable!(),
        };
        if n != r.n {
            return Err("bad_command: element id differs from the table reference".into());
        }
        let (_, table) = self.tables.iter().find(|(t, _)| *t == r.table).ok_or("stale_target")?;
        let el = table.iter().find(|e| e.n == Some(n)).cloned().ok_or("stale_target")?;
        // Re-read: the element must still be there with the same role, name and frame.
        let m = self.frames.back().map(|(_, m)| *m).ok_or("no_frame_mapping")?;
        let tree = self.b.ax.tree(target, m.region, m.frame)?;
        let (now, _) = privacy::element_table(&tree, target, m.frame);
        let same = |e: &AxElement| {
            e.role == el.role
                && (
                    e.title.as_ref(),
                    e.label.as_ref(),
                    e.placeholder.as_ref(),
                    e.id.as_ref(),
                ) == (
                    el.title.as_ref(),
                    el.label.as_ref(),
                    el.placeholder.as_ref(),
                    el.id.as_ref(),
                )
                && (e.x - el.x).abs() <= 1
                && (e.y - el.y).abs() <= 1
                && (e.w - el.w).abs() <= 1
                && (e.h - el.h).abs() <= 1
        };
        let current = now.into_iter().find(same).ok_or("stale_target")?;
        let action = match line {
            Line::PressElement { .. } => AxAction::Press,
            Line::FocusElement { .. } => AxAction::Focus,
            Line::TypeElement { text, .. } => AxAction::Insert(text.clone()),
            _ => unreachable!(),
        };
        if current.enabled == Some(false) && action != AxAction::Focus {
            return Err("element_disabled".into());
        }
        // Background mode must not steal foreground focus (#747): a Focus
        // action (or Press on a text field, which focuses) is refused
        // recoverably so the planner can use coordinates or ask for Drive.
        // Dry-run above already planned it without posting anything.
        if self.cfg.mode == Mode::Background
            && (matches!(action, AxAction::Focus)
                || (matches!(action, AxAction::Press)
                    && matches!(current.role.as_str(), "field" | "combobox" | "document")))
        {
            return Err(
                "background_focus: focusing would steal the foreground in Background mode; use coordinates or Drive mode"
                    .into(),
            );
        }
        let read_back = json!({ "role": current.role, "title": current.title, "label": current.label });
        if self.cfg.mode == Mode::DryRun {
            let verb = match action {
                AxAction::Press => "press",
                AxAction::Focus => "focus",
                AxAction::Insert(_) => "insert",
            };
            return Ok(json!({ "via": "dry-run", "planned": [format!("ax {verb} #{n}")], "element": read_back }));
        }
        let via = self.b.ax.act(target, &current, &action)?;
        Ok(json!({ "via": via, "element": read_back }))
    }

    /// Feed one user input event from the OS monitor. Esc twice stops the
    /// session for good; other user input NACKs what is in flight.
    ///
    /// Takeover follows the macOS client: it applies while commands are in
    /// flight or the agent holds a key or button, and not in background or
    /// guide mode (the user keeps working elsewhere there). Esc twice applies
    /// in every mode. Both let go of whatever the agent holds.
    pub fn on_user_event(&mut self, e: UserEvent) -> Result<Decision, String> {
        self.on_user_event_at(e, None)
    }

    /// Feed one user input event with optional pointer coordinates (global points).
    pub fn on_user_event_at(&mut self, e: UserEvent, pos: Option<Point>) -> Result<Decision, String> {
        let interrupts = !matches!(self.cfg.mode, Mode::Background | Mode::Guide);
        let busy = interrupts && (!self.queue.is_empty() || !self.b.input.held().is_empty());
        let d = self.arbiter.observe_at(e, pos, busy);
        let scope = match d {
            Decision::Ignore => return Ok(d),
            Decision::Interrupt => NackScope::UserInput,
            Decision::KillAll => {
                self.stopped = true;
                NackScope::Escape
            }
        };
        if d == Decision::KillAll {
            let pending = std::mem::take(&mut self.pending_confirms);
            for confirm_id in pending {
                self.send(ev::CONFIRM_REPLY, &ConfirmReply::new(confirm_id, false))?;
            }
        }
        let released = self.release_input();
        self.wake = None;
        let cmd_ids: Vec<String> = self.queue.drain(..).map(|c| c.cmd_id).collect();
        let at = self.now();
        self.finished.extend(cmd_ids.iter().map(|id| CommandResult {
            cmd_id: id.clone(),
            ok: false,
            at,
            error: Some("bad_command: interrupted by the user".into()),
            observed: None,
        }));
        let nack = InputNack {
            scope,
            cmd_ids,
            released,
        };
        self.send(ev::INPUT_NACK, &nack)?;
        self.send_results()?;
        Ok(d)
    }

    /// Publish changed state only. The pointer stays precise on the wire.
    pub fn publish_live_state(&mut self) -> Result<bool, String> {
        if !self.may_talk() {
            return Err(NOT_OURS.into());
        }
        let Some(pointer) = self.b.input.pointer() else {
            return Ok(false);
        };
        let mut state = ClientState::new(self.b.input.held(), None, pointer);
        state.drive_consent = Some(self.cfg.drive_consent);
        let binding = self.binding();
        if let Some(([role, title], app)) = self.b.ax.focused_summary(binding) {
            // A bound summary already verified the process instance. Use the
            // session's spelling even if the executable stem differs in case.
            state.frontmost_app = privacy::frontmost_for_wire(binding, &self.cfg.scope).or(app);
            state.ax_focus = Some(AxFocus {
                role,
                title,
                context: None,
                after_cmd: self.results.last().map(|r| r.cmd_id.clone()),
            });
        }
        self.send_snapshot(state, true)
    }

    /// `client.state` with the pointer and held keys. `frontmost` is the
    /// frontmost app instance; only the target's name is ever sent.
    pub fn send_state(
        &mut self,
        held: Vec<String>,
        pointer: Point,
        frontmost: Option<TargetBinding>,
    ) -> Result<(), String> {
        let state = ClientState {
            held,
            frontmost_app: privacy::frontmost_for_wire(frontmost, &self.cfg.scope),
            frontmost_bundle: None,
            pointer,
            drive_consent: (self.cfg.mode == Mode::Drive).then_some(self.cfg.drive_consent),
            ax_focus: None,
            frames_held: self.frame_hold.as_ref().map(|(h, _)| h.reason.clone()),
            frames_held_since: self.frame_hold.as_ref().map(|(_, since)| *since),
        };
        self.send_snapshot(state, false).map(|_| ())
    }

    /// Send a full `client.state` snapshot (including optional `frontmost_bundle`,
    /// `ax_focus`, `frames_held`, `frames_held_since`, and `drive_consent`).
    /// In Private mode, any `frontmost_app` / `frontmost_bundle` not matching the
    /// bound target app is stripped before sending.
    pub fn send_client_state(&mut self, state: &ClientState) -> Result<(), String> {
        self.send_snapshot(state.clone(), false).map(|_| ())
    }

    fn send_snapshot(&mut self, mut wire: ClientState, deduplicate: bool) -> Result<bool, String> {
        if wire.frames_held.is_none()
            && let Some((h, since)) = &self.frame_hold
        {
            wire.frames_held = Some(h.reason.clone());
            wire.frames_held_since = Some(*since);
        }
        if let CaptureScope::Private { name, .. } = &self.cfg.scope
            && wire.frontmost_app.as_deref() != Some(name.as_str())
        {
            wire.frontmost_app = None;
            wire.frontmost_bundle = None;
        }
        // Explicit state and hold transitions also replace the brain's snapshot.
        let mut coarse = wire.clone();
        coarse.pointer.x = (wire.pointer.x / 50.0).round() * 50.0;
        coarse.pointer.y = (wire.pointer.y / 50.0).round() * 50.0;
        if deduplicate && self.last_sent_state.as_ref() == Some(&coarse) {
            return Ok(false);
        }
        self.send(ev::CLIENT_STATE, &wire)?;
        self.last_sent_state = Some(coarse);
        Ok(true)
    }

    /// The CLI prints these once at exit, after releasing input.
    pub fn refusal_hints(&self) -> impl Iterator<Item = String> + '_ {
        self.refusals.iter().map(|r| format!("{}: {}", r.cmd_id, r.hint))
    }
}

/// Exit, an error or a panic: never leave a key or button down.
impl<T: Transport> Drop for Client<T> {
    fn drop(&mut self) {
        let _ = self.release_input();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_hint_needs_one_unambiguous_input_family() {
        use crate::lines::parse;
        use crate::plan::plan;
        let m = Mapping {
            region: [0.0, 0.0, 10.0, 10.0],
            frame: [10, 10],
        };
        let planned = |l: &str| plan(&parse(l).unwrap(), &m).unwrap();
        assert_eq!(refusal_hint(&planned("click 1 1")), Some(POINTER_REFUSAL_HINT));
        assert_eq!(refusal_hint(&planned(r#"type "x""#)), Some(KEYBOARD_REFUSAL_HINT));
        assert_eq!(refusal_hint(&planned("press a")), Some(KEYBOARD_REFUSAL_HINT));
        assert_eq!(refusal_hint(&planned("wait 10")), None, "sleeps only");
        assert_eq!(refusal_hint(&[]), None, "nothing to post");
        let mixed = [planned("click 1 1"), planned("press a")].concat();
        assert_eq!(refusal_hint(&mixed), None, "both families: no guess");
    }
}
