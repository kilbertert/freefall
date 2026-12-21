//! Asynchronous background brain and live WebSocket desktop session worker.
//!
//! Runs managed Python brain startup, TCP/WebSocket handshake, HMAC owner-proof
//! verification, screen capture, UI Automation, input execution, and wire event
//! pumping on a dedicated background thread so the Win32 UI thread NEVER blocks
//! on subprocess startup or network I/O.
//!
//! On Windows (`#[cfg(windows)]`), real `crate::win::backends` and
//! `crate::win::monitor::Monitor` are used when `use_fake_backends == false`.
//! Setting `use_fake_backends == true` uses `freefall_client_core::fakes` for
//! deterministic offline and cross-platform CI tests.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use freefall_client_core::backend::Backends;
use freefall_client_core::disclosure;
use freefall_client_core::fakes;
use freefall_client_core::owner;
use freefall_client_core::plan::Mapping;
use freefall_client_core::privacy::{CaptureScope, TargetBinding};
use freefall_client_core::protocol::{
    BrainEvent, Capabilities, ClientState, ClockReport, ConfirmRequest, DEFAULT_BRAIN_URL, DEFAULT_CONFIRM_WAIT_CAP_S,
    DrawEvent, ErrorEvent, InkDraw, InkShape, InputTextAppend, LabelUpdated, LiveState, LiveTranscript, Mode, Point,
    SafetyEvent, Say, TaskOrigin, TaskUpdated,
};
use freefall_client_core::runner::FAKE_TARGET;
use freefall_client_core::safety::{Decision, PointerTolerance, UserEvent, UserEventKind};
use freefall_client_core::serde_json::{Map, Value, json};
use freefall_client_core::session::{Client, ClientConfig, ConfirmDecision, ConfirmHandler, SessionObserver};
use freefall_client_core::transport::WsTransport;

use crate::CLIENT_NAME;
use crate::brain::{self, BrainSpawnOptions, StartedBrain};
use crate::state::task_book::{ClockReportInput, TaskUpdateInput};

/// Default WebSocket TCP + upgrade + `session.created` timeout.
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Idle WebSocket pump slice while connected (keeps command latency <= 20 ms).
const PUMP_SLICE: Duration = Duration::from_millis(20);
/// Periodic frame refresh interval while a task is active.
const ACTIVE_FRAME_INTERVAL: Duration = Duration::from_millis(500);
/// Default Live mode frame cadence (frames/sec) until `live.state` specifies `fps`.
const DEFAULT_LIVE_FPS: f64 = 2.0;
/// Refused request error codes that immediately end the active task turn.
const REFUSED_REQUEST_CODES: [&str; 2] = ["missing_key", "dry_run_only"];

/// Capture scope requested by the desktop UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionCaptureScope {
    /// Capture the full monitor (`display` is 1-based; 1 = primary display).
    FullScreen { display: u32 },
    /// Private mode: capture and act only on the named app's windows.
    Private { app_name: String },
}

impl Default for SessionCaptureScope {
    fn default() -> Self {
        Self::FullScreen { display: 1 }
    }
}

/// Configuration for connecting (and optionally auto-starting) a desktop session.
#[derive(Clone, PartialEq)]
pub struct SessionConnectConfig {
    /// Loopback WebSocket URL (e.g. `ws://127.0.0.1:8765/v1/session`).
    pub brain_url: String,
    /// When true, start a managed brain via [`brain::ensure_with_options`] if
    /// none is already listening.
    pub auto_start_brain: bool,
    /// Current executable path used for bundled Python discovery.
    pub exe_path: PathBuf,
    /// Managed brain spawn options (console suppression, flags, child-only keys, log file).
    pub spawn_options: BrainSpawnOptions,
    /// Session execution mode (`DryRun`, `Background`, `Drive`, or `Guide`).
    pub mode: Mode,
    /// Explicit user consent required for `Mode::Drive`.
    pub drive_consent: bool,
    /// Full screen or Private single-app scope.
    pub capture_scope: SessionCaptureScope,
    /// Takeover pointer-drift filter.
    pub pointer_tolerance: PointerTolerance,
    /// Whether confirmations are enabled (`false` asks only for quit/close).
    pub confirmations: bool,
    /// Maximum countdown duration (seconds) for confirmation pills.
    pub confirm_countdown_s: f64,
    /// Whether per-app notes may be shared with the model.
    pub app_notes: bool,
    /// Whether the companion drawing overlay is instantiated (`draw` capability).
    pub has_overlay: bool,
    /// Whether drawings are visible to the model (`draw.visible` capability in full-screen).
    pub drawings_visible: bool,
    /// Whether routine catalog capability is advertised.
    pub routines: bool,
    /// Use deterministic in-memory fake OS backends instead of real Win32 backends.
    pub use_fake_backends: bool,
    /// Timeout for TCP connect, WebSocket upgrade, and `session.created`.
    pub connect_timeout: Duration,
    /// Maximum time to wait for a newly spawned managed brain to listen.
    pub brain_start_wait: Duration,
    /// Optional explicit owner token for externally managed brains (tests/launchers).
    pub owner_token: Option<String>,
    /// Client identifier sent in `session.create` (defaults to [`CLIENT_NAME`]).
    pub client_name: String,
    /// Optional local memory text sent via `memory.set` right after connecting.
    pub memory_text: Option<String>,
}

impl Default for SessionConnectConfig {
    fn default() -> Self {
        Self {
            brain_url: DEFAULT_BRAIN_URL.to_string(),
            auto_start_brain: true,
            exe_path: std::env::current_exe().unwrap_or_default(),
            spawn_options: BrainSpawnOptions::for_gui(),
            mode: Mode::DryRun,
            drive_consent: false,
            capture_scope: SessionCaptureScope::default(),
            pointer_tolerance: PointerTolerance::Standard,
            confirmations: true,
            confirm_countdown_s: DEFAULT_CONFIRM_WAIT_CAP_S,
            app_notes: true,
            has_overlay: true,
            drawings_visible: false,
            routines: false,
            use_fake_backends: !cfg!(windows),
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            brain_start_wait: brain::START_WAIT,
            owner_token: None,
            client_name: CLIENT_NAME.to_string(),
            memory_text: None,
        }
    }
}

impl fmt::Debug for SessionConnectConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionConnectConfig")
            .field("brain_url", &self.brain_url)
            .field("auto_start_brain", &self.auto_start_brain)
            .field("exe_path", &self.exe_path)
            .field("spawn_options", &self.spawn_options)
            .field("mode", &self.mode)
            .field("drive_consent", &self.drive_consent)
            .field("capture_scope", &self.capture_scope)
            .field("pointer_tolerance", &self.pointer_tolerance)
            .field("confirmations", &self.confirmations)
            .field("confirm_countdown_s", &self.confirm_countdown_s)
            .field("app_notes", &self.app_notes)
            .field("has_overlay", &self.has_overlay)
            .field("drawings_visible", &self.drawings_visible)
            .field("routines", &self.routines)
            .field("use_fake_backends", &self.use_fake_backends)
            .field("connect_timeout", &self.connect_timeout)
            .field("brain_start_wait", &self.brain_start_wait)
            .field("owner_token", &self.owner_token.as_ref().map(|_| "[redacted]"))
            .field("client_name", &self.client_name)
            .field("memory_text_len", &self.memory_text.as_ref().map(String::len))
            .finish()
    }
}

/// Commands sent from the UI thread to the background session worker.
#[derive(Debug, Clone)]
pub enum SessionCommand {
    Connect(SessionConnectConfig),
    Reconnect(Option<SessionConnectConfig>),
    Disconnect,
    Ask {
        text: String,
        replay: bool,
    },
    UpdateMode(Mode),
    UpdateDriveConsent(bool),
    UpdateCaptureScope(SessionCaptureScope),
    UpdatePointerTolerance(PointerTolerance),
    UpdateConfirmations {
        enabled: bool,
        countdown_s: f64,
    },
    UpdateDrawVisible(bool),
    AudioChunk(Vec<u8>),
    AudioEnd {
        pointer: Option<Point>,
    },
    ConfirmReply {
        id: String,
        approved: bool,
    },
    DrawEvent(DrawEvent),
    LiveStart {
        provider: Option<String>,
        speak: Option<bool>,
    },
    LiveStop,
    AnswerInsert {
        text: String,
    },
    StopAll,
    Shutdown,
}

/// Events emitted by the background session worker to the UI thread.
#[derive(Debug, Clone, PartialEq)]
pub enum SessionUiEvent {
    Connecting,
    Connected {
        session_id: String,
        recipients: Vec<String>,
        verified: bool,
    },
    Unreachable {
        error: String,
    },
    LabelChanged {
        label: String,
        detail: Option<String>,
    },
    BuddyFlyTo {
        x: f64,
        y: f64,
        display: Option<u32>,
        withdrawn: bool,
    },
    TaskUpdated(TaskUpdated),
    StepRecorded {
        cmd_id: String,
        line: String,
        ok: bool,
        via: String,
        error: Option<String>,
        waited_ms: Option<f64>,
    },
    ClockReported(ClockReport),
    ConfirmRequested {
        id: String,
        summary: String,
        wait_secs: f64,
    },
    ConfirmCleared {
        id: Option<String>,
    },
    InkDrawn(InkDraw),
    SpokenReply {
        text: String,
    },
    AnswerText {
        text: String,
        is_problem: bool,
    },
    LiveStateChanged(LiveState),
    LiveTranscript(LiveTranscript),
    VoiceOutPcm {
        ts: f64,
        seq: u32,
        pcm16le: Vec<u8>,
    },
    StoppedByUser,
}

/// Convert a protocol [`TaskUpdated`] into [`TaskUpdateInput`] for `TaskBook`.
pub fn to_task_update_input(task: &TaskUpdated) -> TaskUpdateInput {
    TaskUpdateInput {
        task_id: task.task_id.to_string(),
        state: task.state.clone(),
        title: task.title.clone(),
        notes: task.notes.clone(),
        origin: task.origin.map(|o| match o {
            TaskOrigin::User => "user".to_string(),
            TaskOrigin::Model => "model".to_string(),
        }),
    }
}

/// Convert a protocol [`ClockReport`] into [`ClockReportInput`] for `TaskBook`.
pub fn to_clock_report_input(report: &ClockReport) -> ClockReportInput {
    ClockReportInput {
        cmd_id: report.cmd_id.clone(),
        obs: report.obs,
        net: report.net,
        inf: report.inf,
        line: report.line,
        disp: report.disp,
        app: report.app,
        fb: report.fb,
    }
}

/// Handle to the dedicated background desktop session thread.
///
/// Dropping [`DesktopSession`] sends [`SessionCommand::Shutdown`], tears down
/// the WebSocket session (releasing any held input), stops any managed
/// `StartedBrain`, and joins the background thread so zero orphan processes
/// outlive the handle.
pub struct DesktopSession {
    cmd_tx: Sender<SessionCommand>,
    event_rx: Receiver<SessionUiEvent>,
    worker: Option<JoinHandle<()>>,
}

impl DesktopSession {
    /// Spawn the background session thread immediately without blocking the caller.
    ///
    /// `wake_ui` is invoked every time a [`SessionUiEvent`] is pushed onto the
    /// event channel so the Win32 UI thread can drain events immediately.
    pub fn spawn(wake_ui: impl Fn() + Send + 'static) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        let emitter = EventEmitter {
            tx: event_tx,
            wake: Arc::new(Mutex::new(Box::new(wake_ui))),
        };
        let worker = thread::Builder::new()
            .name("freefall-desktop-session".to_string())
            .spawn(move || run_worker(cmd_rx, emitter))
            .expect("spawn freefall-desktop-session thread");
        Self {
            cmd_tx,
            event_rx,
            worker: Some(worker),
        }
    }

    /// Enqueue a command for the background session thread (never blocks).
    pub fn send(&self, cmd: SessionCommand) -> Result<(), String> {
        self.cmd_tx
            .send(cmd)
            .map_err(|_| "desktop session worker has stopped".to_string())
    }

    /// Clone a lightweight command sender for background audio/input callbacks.
    pub fn sender_handle(&self) -> Sender<SessionCommand> {
        self.cmd_tx.clone()
    }

    /// Pop one pending UI event if available (non-blocking).
    pub fn try_recv(&self) -> Option<SessionUiEvent> {
        self.event_rx.try_recv().ok()
    }

    /// Drain all currently queued UI events (non-blocking).
    pub fn drain_events(&self) -> Vec<SessionUiEvent> {
        self.event_rx.try_iter().collect()
    }

    /// Wait up to `timeout` for the next UI event (primarily for tests).
    pub fn recv_timeout(&self, timeout: Duration) -> Option<SessionUiEvent> {
        self.event_rx.recv_timeout(timeout).ok()
    }

    /// Cleanly stop the active session, terminate any managed brain, and join
    /// the background thread. Safe to call more than once.
    pub fn shutdown(&mut self) {
        let _ = self.cmd_tx.send(SessionCommand::Shutdown);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for DesktopSession {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[derive(Clone)]
struct EventEmitter {
    tx: Sender<SessionUiEvent>,
    wake: Arc<Mutex<Box<dyn Fn() + Send + 'static>>>,
}

impl EventEmitter {
    fn emit(&self, event: SessionUiEvent) {
        if self.tx.send(event).is_ok()
            && let Ok(wake) = self.wake.lock()
        {
            wake();
        }
    }
}

#[derive(Default)]
struct ObserverState {
    task_active: bool,
    live_active: bool,
    live_fps: f64,
    confirm_starts: HashMap<String, (Option<String>, Instant)>,
}

struct DesktopObserver {
    emitter: EventEmitter,
    shared: Arc<Mutex<ObserverState>>,
}

impl SessionObserver for DesktopObserver {
    fn on_label_updated(&mut self, label: &LabelUpdated) {
        let cleared_any = if matches!(label.label.as_str(), "Paused" | "Listening") {
            let mut st = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            st.task_active = false;
            let had = !st.confirm_starts.is_empty();
            st.confirm_starts.clear();
            had
        } else {
            false
        };
        if cleared_any {
            self.emitter.emit(SessionUiEvent::ConfirmCleared { id: None });
        }
        self.emitter.emit(SessionUiEvent::LabelChanged {
            label: label.label.clone(),
            detail: label.detail.clone(),
        });
    }

    fn on_safety_started(&mut self, event: &SafetyEvent) {
        if let Some(t) = event.target {
            self.emitter.emit(SessionUiEvent::BuddyFlyTo {
                x: t.x,
                y: t.y,
                display: t.display,
                withdrawn: false,
            });
        }
    }

    fn on_safety_finished(&mut self, event: &SafetyEvent) {
        if event.withdrawn == Some(true) {
            self.emitter.emit(SessionUiEvent::BuddyFlyTo {
                x: 0.0,
                y: 0.0,
                display: None,
                withdrawn: true,
            });
        }
    }

    fn on_confirm_request(&mut self, request: &ConfirmRequest, effective_wait_s: f64) {
        {
            let mut st = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            st.confirm_starts
                .insert(request.confirm_id.clone(), (request.cmd_id.clone(), Instant::now()));
        }
        self.emitter.emit(SessionUiEvent::ConfirmRequested {
            id: request.confirm_id.clone(),
            summary: request.summary.clone(),
            wait_secs: effective_wait_s,
        });
    }

    fn on_ink_draw(&mut self, draw: &InkDraw) {
        self.emitter.emit(SessionUiEvent::InkDrawn(draw.clone()));
    }

    fn on_say(&mut self, say: &Say) {
        self.emitter
            .emit(SessionUiEvent::SpokenReply { text: say.text.clone() });
        self.emitter.emit(SessionUiEvent::AnswerText {
            text: say.text.clone(),
            is_problem: false,
        });
    }

    fn on_task_updated(&mut self, task: &TaskUpdated) {
        {
            let mut st = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            match task.state.as_str() {
                "active" | "queued" => st.task_active = true,
                "done" | "stopped" => st.task_active = false,
                _ => {}
            }
        }
        self.emitter.emit(SessionUiEvent::TaskUpdated(task.clone()));
    }

    fn on_clock_report(&mut self, report: &ClockReport) {
        self.emitter.emit(SessionUiEvent::ClockReported(report.clone()));
    }

    fn on_live_state(&mut self, state: &LiveState) {
        {
            let mut st = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            st.live_active = state.on;
            if let Some(fps) = state.fps
                && fps.is_finite()
                && fps > 0.0
            {
                st.live_fps = fps.clamp(0.2, 5.0);
            }
        }
        self.emitter.emit(SessionUiEvent::LiveStateChanged(state.clone()));
    }

    fn on_live_transcript(&mut self, transcript: &LiveTranscript) {
        self.emitter.emit(SessionUiEvent::LiveTranscript(transcript.clone()));
    }

    fn on_voice_out(&mut self, ts: f64, seq: u32, pcm16le: &[u8]) {
        self.emitter.emit(SessionUiEvent::VoiceOutPcm {
            ts,
            seq,
            pcm16le: pcm16le.to_vec(),
        });
    }

    fn on_error(&mut self, error: &ErrorEvent) {
        if REFUSED_REQUEST_CODES.contains(&error.code.as_str()) {
            let mut st = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            st.task_active = false;
        }
        self.emitter.emit(SessionUiEvent::AnswerText {
            text: error.message.clone(),
            is_problem: true,
        });
    }
}

struct InteractiveConfirmHandler;

impl ConfirmHandler for InteractiveConfirmHandler {
    fn on_confirm(&mut self, _request: &ConfirmRequest, _effective_wait_s: f64) -> ConfirmDecision {
        ConfirmDecision::Pending
    }
}

struct ActiveSession {
    client: Client<WsTransport>,
    observer: Arc<Mutex<ObserverState>>,
    cmd_lines: HashMap<String, (String, Option<u32>)>,
    waited_by_cmd: HashMap<String, f64>,
    seen_results: usize,
    last_frame: Option<Instant>,
    reported_stop: bool,
}

impl ActiveSession {
    fn is_task_active(&self) -> bool {
        self.observer.lock().unwrap_or_else(|e| e.into_inner()).task_active
    }

    fn is_live_active(&self) -> bool {
        self.observer.lock().unwrap_or_else(|e| e.into_inner()).live_active
    }

    fn live_interval(&self) -> Duration {
        let fps = self.observer.lock().unwrap_or_else(|e| e.into_inner()).live_fps;
        let clamped = if fps.is_finite() && fps > 0.0 {
            fps.clamp(0.2, 5.0)
        } else {
            DEFAULT_LIVE_FPS
        };
        Duration::from_secs_f64(1.0 / clamped)
    }

    fn set_task_active(&self, active: bool) {
        self.observer.lock().unwrap_or_else(|e| e.into_inner()).task_active = active;
    }

    fn set_live_active(&self, active: bool) {
        self.observer.lock().unwrap_or_else(|e| e.into_inner()).live_active = active;
    }

    fn take_confirm_wait(&mut self, confirm_id: &str) {
        let removed = self
            .observer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .confirm_starts
            .remove(confirm_id);
        if let Some((Some(cmd_id), started)) = removed {
            self.waited_by_cmd
                .insert(cmd_id, started.elapsed().as_secs_f64() * 1000.0);
        }
    }

    fn clear_confirm_starts(&self) {
        self.observer
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .confirm_starts
            .clear();
    }
}

struct Worker {
    emitter: EventEmitter,
    last_config: Option<SessionConnectConfig>,
    managed_brain: Option<StartedBrain>,
    active_url: Option<String>,
    active_owner_token: Option<String>,
    session: Option<ActiveSession>,
    pending_asks: VecDeque<(String, bool)>,
    #[cfg(windows)]
    com_initialized: bool,
}

impl Worker {
    fn new(emitter: EventEmitter) -> Self {
        Self {
            emitter,
            last_config: None,
            managed_brain: None,
            active_url: None,
            active_owner_token: None,
            session: None,
            pending_asks: VecDeque::new(),
            #[cfg(windows)]
            com_initialized: false,
        }
    }

    fn disconnect_all(&mut self) {
        self.session = None;
        self.managed_brain = None;
        self.active_url = None;
        self.active_owner_token = None;
        self.pending_asks.clear();
    }

    fn disconnect_socket_only(&mut self) {
        self.session = None;
    }

    fn connect(&mut self, cfg: SessionConnectConfig, keep_managed_brain: bool) {
        self.last_config = Some(cfg.clone());
        if keep_managed_brain {
            self.disconnect_socket_only();
        } else {
            self.session = None;
            self.managed_brain = None;
            self.active_url = None;
            self.active_owner_token = None;
        }
        self.emitter.emit(SessionUiEvent::Connecting);

        let (url, owner_token) = if keep_managed_brain && let Some(existing_url) = self.active_url.clone() {
            (existing_url, self.active_owner_token.clone())
        } else if cfg.auto_start_brain {
            match brain::ensure_with_options_and_launcher(
                &cfg.brain_url,
                &cfg.exe_path,
                cfg.brain_start_wait,
                cfg.owner_token.clone().or_else(|| owner::from_env(&cfg.brain_url)),
                &cfg.spawn_options,
            ) {
                Ok(ensured) => {
                    self.managed_brain = ensured.started;
                    self.active_url = Some(ensured.url.clone());
                    self.active_owner_token = ensured.owner_token.clone();
                    (ensured.url, ensured.owner_token)
                }
                Err(error) => {
                    self.disconnect_all();
                    self.emitter.emit(SessionUiEvent::Unreachable { error });
                    return;
                }
            }
        } else {
            let token = cfg.owner_token.clone().or_else(|| owner::from_env(&cfg.brain_url));
            self.active_url = Some(cfg.brain_url.clone());
            self.active_owner_token = token.clone();
            (cfg.brain_url.clone(), token)
        };

        let verified = owner_token.is_some();
        let (backends, scope, user_monitor) = match self.build_backends(&cfg) {
            Ok(parts) => parts,
            Err(error) => {
                if !keep_managed_brain {
                    self.managed_brain = None;
                }
                self.emitter.emit(SessionUiEvent::Unreachable { error });
                return;
            }
        };

        let transport = match WsTransport::connect(&url, cfg.connect_timeout) {
            Ok(t) => t,
            Err(err) => {
                let error = self.append_brain_exit(err);
                if !keep_managed_brain {
                    self.managed_brain = None;
                }
                self.emitter.emit(SessionUiEvent::Unreachable { error });
                return;
            }
        };

        let private_mode = matches!(scope, CaptureScope::Private { .. });
        let mut client_cfg = ClientConfig::new(&cfg.client_name);
        client_cfg.mode = cfg.mode;
        client_cfg.drive_consent = cfg.drive_consent;
        client_cfg.scope = scope;
        client_cfg.confirmations = cfg.confirmations;
        client_cfg.confirm_countdown_s = cfg.confirm_countdown_s;
        client_cfg.app_notes = cfg.app_notes;
        client_cfg.pointer_tolerance = cfg.pointer_tolerance;
        client_cfg.capabilities = Some(Capabilities::desktop(
            cfg.has_overlay,
            cfg.drawings_visible,
            private_mode,
            cfg.routines,
        ));
        client_cfg.owner_token = owner_token;

        let mut client = Client::new(client_cfg, transport, backends);
        if let Some(monitor) = user_monitor {
            client.set_user_monitor(monitor);
        }
        client.set_confirm_handler(Box::new(InteractiveConfirmHandler));

        let observer_shared = Arc::new(Mutex::new(ObserverState {
            task_active: false,
            live_active: false,
            live_fps: DEFAULT_LIVE_FPS,
            confirm_starts: HashMap::new(),
        }));
        client.set_observer(Box::new(DesktopObserver {
            emitter: self.emitter.clone(),
            shared: Arc::clone(&observer_shared),
        }));

        let created = match client.start(cfg.connect_timeout) {
            Ok(c) => c,
            Err(err) => {
                let error = self.append_brain_exit(err);
                drop(client);
                if !keep_managed_brain {
                    self.managed_brain = None;
                }
                self.emitter.emit(SessionUiEvent::Unreachable { error });
                return;
            }
        };

        let _ = client.publish_live_state();
        if let Some(memory) = cfg.memory_text.as_deref()
            && !memory.trim().is_empty()
        {
            let _ = client.send_memory_set(memory);
        }

        let mut recipients = disclosure::recipients(&created, &disclosure::env_base_url);
        recipients.extend(disclosure::brain_recipient(&url));

        self.session = Some(ActiveSession {
            client,
            observer: observer_shared,
            cmd_lines: HashMap::new(),
            waited_by_cmd: HashMap::new(),
            seen_results: 0,
            last_frame: None,
            reported_stop: false,
        });

        self.emitter.emit(SessionUiEvent::Connected {
            session_id: created.session,
            recipients,
            verified,
        });

        // Flush any asks queued while connecting.
        while let Some((text, replay)) = self.pending_asks.pop_front() {
            if !self.send_ask_live(&text, replay) {
                break;
            }
        }
    }

    fn build_backends(
        &mut self,
        cfg: &SessionConnectConfig,
    ) -> Result<
        (
            Backends,
            CaptureScope,
            Option<freefall_client_core::session::UserMonitor>,
        ),
        String,
    > {
        if cfg.use_fake_backends {
            let (target, scope) = match &cfg.capture_scope {
                SessionCaptureScope::FullScreen { display } => (None, CaptureScope::FullScreen { display: *display }),
                SessionCaptureScope::Private { app_name } => (
                    Some(FAKE_TARGET),
                    CaptureScope::Private {
                        display: 1,
                        binding: FAKE_TARGET,
                        name: app_name.clone(),
                    },
                ),
            };
            return Ok((fakes::backends(target).0, scope, None));
        }

        #[cfg(windows)]
        {
            if !self.com_initialized {
                // Ignore RPC_E_CHANGED_MODE if the host already configured COM.
                let _ = crate::win::init();
                self.com_initialized = true;
            }
            let (target, private_name): (Option<TargetBinding>, Option<String>) = match &cfg.capture_scope {
                SessionCaptureScope::FullScreen { .. } => (None, None),
                SessionCaptureScope::Private { app_name } => {
                    (Some(crate::win::find_target(app_name)?), Some(app_name.clone()))
                }
            };
            let backends = crate::win::backends(target, cfg.mode == Mode::Background)?;
            let scope = match (target, private_name) {
                (Some(binding), Some(name)) => {
                    let displays = backends.capture.displays();
                    let display = match displays.as_slice() {
                        [] => return Err("no display".to_string()),
                        [only] => only.id,
                        all => select_private_display(binding, all, &backends.capture.windows())
                            .ok_or_else(|| format!("no visible window of {name:?} on any display"))?,
                    };
                    CaptureScope::Private { display, binding, name }
                }
                _ => match cfg.capture_scope {
                    SessionCaptureScope::FullScreen { display } => CaptureScope::FullScreen { display },
                    SessionCaptureScope::Private { .. } => unreachable!(),
                },
            };
            let monitor = crate::win::monitor::Monitor::start()?;
            let user_monitor: freefall_client_core::session::UserMonitor = Box::new(move || monitor.drain());
            Ok((backends, scope, Some(user_monitor)))
        }

        #[cfg(not(windows))]
        {
            let _ = TargetBinding { pid: 0, start_time: 0 };
            Err("real Windows backends run on Windows only; set use_fake_backends = true here".to_string())
        }
    }

    fn append_brain_exit(&mut self, err: String) -> String {
        if let Some(brain) = &mut self.managed_brain
            && let Some(why) = brain.exited()
        {
            return format!("{err}\n{why}");
        }
        err
    }

    fn fail_session(&mut self, err: String) {
        let error = self.append_brain_exit(err);
        self.session = None;
        self.emitter.emit(SessionUiEvent::Unreachable { error });
    }

    fn send_ask_live(&mut self, text: &str, replay: bool) -> bool {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return true;
        }
        let res = {
            let Some(sess) = &mut self.session else {
                return false;
            };
            sess.client.resume_input();
            sess.reported_stop = false;
            let cap = sess.client.capture_once();
            let send = cap.and_then(|_| {
                sess.last_frame = Some(Instant::now());
                let _ = sess.client.publish_live_state();
                sess.client
                    .send_text_append(&InputTextAppend::new(trimmed).with_replay(replay))
            });
            if send.is_ok() {
                sess.set_task_active(true);
            }
            send
        };
        if let Err(err) = res {
            self.fail_session(err);
            return false;
        }
        true
    }

    fn handle_command(&mut self, cmd: SessionCommand) -> bool {
        match cmd {
            SessionCommand::Shutdown => {
                self.disconnect_all();
                return false;
            }
            SessionCommand::Connect(cfg) => {
                self.connect(cfg, false);
            }
            SessionCommand::Reconnect(maybe_cfg) => {
                if let Some(cfg) = maybe_cfg.or_else(|| self.last_config.clone()) {
                    self.connect(cfg, false);
                } else {
                    self.emitter.emit(SessionUiEvent::Unreachable {
                        error: "cannot reconnect: no session configuration yet".to_string(),
                    });
                }
            }
            SessionCommand::Disconnect => {
                self.disconnect_all();
            }
            SessionCommand::Ask { text, replay } => {
                if self.session.is_some() {
                    self.send_ask_live(&text, replay);
                } else if let Some(cfg) = self.last_config.clone() {
                    self.pending_asks.push_back((text, replay));
                    self.connect(cfg, false);
                } else {
                    self.emitter.emit(SessionUiEvent::Unreachable {
                        error: "cannot send ask: session is not connected".to_string(),
                    });
                }
            }
            SessionCommand::UpdateMode(mode) => {
                if let Some(cfg) = &mut self.last_config {
                    let changed = cfg.mode != mode;
                    cfg.mode = mode;
                    if changed && self.session.is_some() {
                        let next = cfg.clone();
                        self.connect(next, true);
                    }
                }
            }
            SessionCommand::UpdateDriveConsent(consent) => {
                if let Some(cfg) = &mut self.last_config {
                    cfg.drive_consent = consent;
                }
                let res = if let Some(sess) = &mut self.session {
                    sess.client.cfg.drive_consent = consent;
                    let mut state = ClientState::new(Vec::new(), None, Point { x: 0.0, y: 0.0 });
                    state.drive_consent = Some(consent);
                    Some(sess.client.send_client_state(&state))
                } else {
                    None
                };
                if let Some(Err(err)) = res {
                    self.fail_session(err);
                }
            }
            SessionCommand::UpdateCaptureScope(scope) => {
                if let Some(cfg) = &mut self.last_config {
                    let changed = cfg.capture_scope != scope;
                    cfg.capture_scope = scope;
                    if changed && self.session.is_some() {
                        let next = cfg.clone();
                        self.connect(next, true);
                    }
                }
            }
            SessionCommand::UpdatePointerTolerance(tol) => {
                if let Some(cfg) = &mut self.last_config {
                    cfg.pointer_tolerance = tol;
                }
                if let Some(sess) = &mut self.session {
                    sess.client.set_pointer_tolerance(tol);
                }
            }
            SessionCommand::UpdateConfirmations { enabled, countdown_s } => {
                let mut need_reopen = false;
                if let Some(cfg) = &mut self.last_config {
                    need_reopen = cfg.confirmations != enabled;
                    cfg.confirmations = enabled;
                    cfg.confirm_countdown_s = countdown_s;
                }
                if let Some(sess) = &mut self.session {
                    sess.client.cfg.confirm_countdown_s = countdown_s;
                }
                if need_reopen
                    && self.session.is_some()
                    && let Some(next) = self.last_config.clone()
                {
                    self.connect(next, true);
                }
            }
            SessionCommand::UpdateDrawVisible(visible) => {
                if let Some(cfg) = &mut self.last_config {
                    let changed = cfg.drawings_visible != visible;
                    cfg.drawings_visible = visible;
                    if changed && self.session.is_some() {
                        let next = cfg.clone();
                        self.connect(next, true);
                    }
                }
            }
            SessionCommand::AudioChunk(pcm) => {
                let res = self.session.as_mut().map(|s| s.client.send_audio_chunk(&pcm));
                if let Some(Err(err)) = res {
                    self.fail_session(err);
                }
            }
            SessionCommand::AudioEnd { pointer } => {
                let res = self.session.as_mut().map(|s| {
                    s.client.resume_input();
                    s.reported_stop = false;
                    let needs_frame = s.last_frame.is_none_or(|t| t.elapsed() >= ACTIVE_FRAME_INTERVAL);
                    if needs_frame {
                        s.client.capture_once()?;
                        s.last_frame = Some(Instant::now());
                    }
                    s.client.send_audio_end(pointer)?;
                    s.set_task_active(true);
                    Ok::<(), String>(())
                });
                if let Some(Err(err)) = res {
                    self.fail_session(err);
                }
            }
            SessionCommand::ConfirmReply { id, approved } => {
                let res = self.session.as_mut().map(|s| {
                    s.take_confirm_wait(&id);
                    s.client.send_confirm_reply(&id, approved)
                });
                self.emitter.emit(SessionUiEvent::ConfirmCleared { id: Some(id) });
                if let Some(Err(err)) = res {
                    self.fail_session(err);
                }
            }
            SessionCommand::DrawEvent(ev) => {
                let res = self.session.as_mut().map(|s| s.client.send_draw_event(&ev));
                if let Some(Err(err)) = res {
                    self.fail_session(err);
                }
            }
            SessionCommand::LiveStart { provider, speak } => {
                let res = self.session.as_mut().map(|s| {
                    s.reported_stop = false;
                    let _ = s.client.capture_once();
                    s.last_frame = Some(Instant::now());
                    s.client.send_live_start(provider.as_deref(), speak)?;
                    s.set_live_active(true);
                    Ok::<(), String>(())
                });
                if let Some(Err(err)) = res {
                    self.fail_session(err);
                }
            }
            SessionCommand::LiveStop => {
                let res = self.session.as_mut().map(|s| {
                    s.set_live_active(false);
                    s.client.send_live_stop()
                });
                if let Some(Err(err)) = res {
                    self.fail_session(err);
                }
            }
            SessionCommand::AnswerInsert { text } => {
                let res = self.session.as_mut().map(|s| {
                    s.reported_stop = false;
                    s.client.send_answer_insert(&text)
                });
                if let Some(Err(err)) = res {
                    self.fail_session(err);
                }
            }
            SessionCommand::StopAll => {
                self.pending_asks.clear();
                let res = self.session.as_mut().map(|s| {
                    let was_live = s.is_live_active();
                    s.set_task_active(false);
                    s.set_live_active(false);
                    s.clear_confirm_starts();
                    if was_live {
                        let _ = s.client.send_live_stop();
                    }
                    let t = s.client.now();
                    let esc = UserEvent {
                        kind: UserEventKind::KeyDown { escape: true },
                        tag: 0,
                        t,
                    };
                    let _ = s.client.on_user_event(esc)?;
                    let _ = s.client.on_user_event(UserEvent { t: t + 0.01, ..esc })?;
                    s.reported_stop = true;
                    Ok::<(), String>(())
                });
                self.emitter.emit(SessionUiEvent::ConfirmCleared { id: None });
                self.emitter.emit(SessionUiEvent::StoppedByUser);
                if let Some(Err(err)) = res {
                    self.fail_session(err);
                }
            }
        }
        true
    }

    fn tick_connected(&mut self) {
        if let Some(brain) = &mut self.managed_brain
            && let Some(why) = brain.exited()
        {
            self.session = None;
            self.emitter.emit(SessionUiEvent::Unreachable { error: why });
            return;
        }

        // Poll user input monitor (Esc twice / takeover on Windows).
        let user_poll = self.session.as_mut().map(|s| s.client.poll_user());
        match user_poll {
            Some(Ok(Decision::KillAll)) => {
                if let Some(s) = &mut self.session {
                    s.set_task_active(false);
                    s.set_live_active(false);
                    s.clear_confirm_starts();
                    s.reported_stop = true;
                }
                self.emitter.emit(SessionUiEvent::ConfirmCleared { id: None });
                self.emitter.emit(SessionUiEvent::StoppedByUser);
            }
            Some(Err(err)) => {
                self.fail_session(err);
                return;
            }
            _ => {}
        }

        // Pump one WebSocket event or command queue wait.
        let pumped = self.session.as_mut().map(|s| s.client.pump(PUMP_SLICE));
        match pumped {
            Some(Ok(Some(BrainEvent::Commands(batch)))) => {
                if let Some(s) = &mut self.session {
                    for cmd in &batch.cmds {
                        s.cmd_lines.insert(
                            cmd.cmd_id.clone(),
                            (cmd.line.clone(), cmd.frame_seq.or(batch.frame_seq)),
                        );
                        if let Some(t) = cmd.target {
                            self.emitter.emit(SessionUiEvent::BuddyFlyTo {
                                x: t.x,
                                y: t.y,
                                display: t.display,
                                withdrawn: false,
                            });
                        }
                    }
                }
            }
            Some(Ok(_)) => {}
            Some(Err(err)) => {
                self.fail_session(err);
                return;
            }
            None => return,
        }

        // Detect kill-switch tripped inside `pump` while running a batch.
        let newly_stopped = self.session.as_mut().is_some_and(|s| {
            if s.client.stopped() && !s.reported_stop {
                s.reported_stop = true;
                s.set_task_active(false);
                s.set_live_active(false);
                s.clear_confirm_starts();
                true
            } else {
                false
            }
        });
        if newly_stopped {
            self.emitter.emit(SessionUiEvent::ConfirmCleared { id: None });
            self.emitter.emit(SessionUiEvent::StoppedByUser);
        }

        // Emit StepRecorded (plus answer/overlay UI events for x-draw lines) for newly finished command results.
        let mut had_new_results = false;
        let mut new_events = Vec::new();
        if let Some(s) = &mut self.session {
            while s.seen_results < s.client.results.len() {
                let r = &s.client.results[s.seen_results];
                s.seen_results += 1;
                had_new_results = true;
                let (line, frame_seq) = s.cmd_lines.remove(&r.cmd_id).unwrap_or_default();
                let via = r
                    .observed
                    .as_ref()
                    .and_then(|v| v.get("via"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let waited_ms = s.waited_by_cmd.remove(&r.cmd_id);
                if r.ok {
                    new_events.extend(ui_events_for_completed_draw_line(
                        &line,
                        s.client.mapping_for_seq(frame_seq),
                    ));
                }
                new_events.push(SessionUiEvent::StepRecorded {
                    cmd_id: r.cmd_id.clone(),
                    line,
                    ok: r.ok,
                    via,
                    error: r.error.clone(),
                    waited_ms,
                });
            }
            if had_new_results && !s.client.stopped() {
                let _ = s.client.publish_live_state();
            }
        }
        for ev in new_events {
            self.emitter.emit(ev);
        }

        // Capture a fresh frame after command execution or periodically during
        // active tasks / Live sessions so the brain observes updated state.
        let capture_res = self.session.as_mut().and_then(|s| {
            if s.client.stopped() {
                return None;
            }
            let live = s.is_live_active();
            let active = s.is_task_active();
            if !live && !active {
                return None;
            }
            let interval = if live { s.live_interval() } else { ACTIVE_FRAME_INTERVAL };
            let due = had_new_results || s.last_frame.is_none_or(|t| t.elapsed() >= interval);
            if !due {
                return None;
            }
            s.last_frame = Some(Instant::now());
            Some(s.client.capture_once())
        });
        if let Some(Err(err)) = capture_res {
            self.fail_session(err);
        }
    }
}

#[cfg(windows)]
fn select_private_display(
    binding: TargetBinding,
    displays: &[freefall_client_core::protocol::DisplayInfo],
    windows: &[freefall_client_core::privacy::WindowInfo],
) -> Option<u32> {
    for window in windows.iter().filter(|w| w.owner == binding && w.on_screen) {
        let mut best = None;
        let mut best_area = 0.0;
        for d in displays {
            let [dx, dy] = d.origin;
            let x1 = window.rect[0].max(dx);
            let y1 = window.rect[1].max(dy);
            let x2 = (window.rect[0] + window.rect[2]).min(dx + d.width_pt);
            let y2 = (window.rect[1] + window.rect[3]).min(dy + d.height_pt);
            if x2 > x1 && y2 > y1 {
                let area = (x2 - x1) * (y2 - y1);
                if area > best_area {
                    best_area = area;
                    best = Some(d.id);
                }
            }
        }
        if best.is_some() {
            return best;
        }
    }
    None
}

fn json_map(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

/// Translate a completed `x-draw` / `answer` command line into desktop UI events
/// so Popover displays `answer "..."` cards and the overlay renders draw shapes.
pub fn ui_events_for_completed_draw_line(line: &str, mapping: Option<Mapping>) -> Vec<SessionUiEvent> {
    use crate::draw::DrawShape;

    let mut out = Vec::new();
    match crate::draw::parse_draw_line(line, None, None) {
        Some(crate::draw::DrawParseOutcome::Command(crate::draw::DrawCommand::Clear)) => {
            out.push(SessionUiEvent::InkDrawn(InkDraw {
                shape: InkShape::Clear,
                params: Map::new(),
                color: None,
                ttl_ms: None,
            }));
        }
        Some(crate::draw::DrawParseOutcome::Command(crate::draw::DrawCommand::Draw(spec))) => {
            if spec.shape == crate::draw::DrawShape::Answer {
                if let Some(text) = spec.text.filter(|t| !t.trim().is_empty()) {
                    out.push(SessionUiEvent::AnswerText {
                        text,
                        is_problem: false,
                    });
                }
                return out;
            }
            // Draw coordinates are edges, not the pixel centres used for input.
            let m = mapping.filter(|m| !m.frame.contains(&0)).unwrap_or(Mapping {
                region: [0.0, 0.0, 1.0, 1.0],
                frame: [1, 1],
            });
            let width = |w: i64| (w as f64 / m.frame[0] as f64) * m.region[2];
            let height = |h: i64| (h as f64 / m.frame[1] as f64) * m.region[3];
            let x = |fx| m.region[0] + width(fx);
            let y = |fy| m.region[1] + height(fy);
            let (shape, params) = match (spec.shape, spec.nums.as_slice()) {
                (DrawShape::Box | DrawShape::Highlight | DrawShape::Ellipse, &[fx, fy, w, h]) => {
                    let mut params = json!({
                        "x": x(fx), "y": y(fy), "w": width(w), "h": height(h), "text": spec.text,
                    });
                    if spec.shape == DrawShape::Highlight {
                        params["highlight"] = json!(true);
                    }
                    let shape = if spec.shape == DrawShape::Ellipse {
                        InkShape::Circle
                    } else {
                        InkShape::Rect
                    };
                    (shape, params)
                }
                (DrawShape::Circle, &[fx, fy, radius]) => {
                    // Like DrawGeometry::place, scale the single radius horizontally.
                    let (cx, cy, r) = (x(fx), y(fy), width(radius));
                    (
                        InkShape::Circle,
                        json!({
                            "x": cx - r, "y": cy - r, "w": 2.0 * r, "h": 2.0 * r,
                            "cx": cx, "cy": cy, "r": r, "text": spec.text,
                        }),
                    )
                }
                (DrawShape::Arrow | DrawShape::Line, &[ax, ay, bx, by]) => {
                    let (x1, y1, x2, y2) = (x(ax), y(ay), x(bx), y(by));
                    let mut params = json!({
                        "x1": x1, "y1": y1, "x2": x2, "y2": y2, "x": x1, "y": y1,
                        "w": (x2 - x1).abs().max(8.0), "h": (y2 - y1).abs().max(8.0),
                    });
                    if spec.shape == DrawShape::Arrow {
                        params["text"] = json!(spec.text);
                        (InkShape::Arrow, params)
                    } else {
                        (InkShape::Line, params)
                    }
                }
                (DrawShape::Step, &[fx, fy]) => {
                    let text = spec.text.or_else(|| spec.step.map(|k| k.to_string()));
                    (
                        InkShape::Text,
                        json!({"step": spec.step, "x": x(fx), "y": y(fy), "text": text}),
                    )
                }
                (DrawShape::Label | DrawShape::Card | DrawShape::Text, &[fx, fy]) => (
                    InkShape::Text,
                    json!({"kind": spec.shape.as_str(), "x": x(fx), "y": y(fy), "text": spec.text}),
                ),
                _ => return out,
            };
            out.push(SessionUiEvent::InkDrawn(InkDraw {
                shape,
                params: json_map(params),
                color: spec.color,
                ttl_ms: if spec.keep { None } else { Some(4500) },
            }));
        }
        _ => {}
    }
    out
}

fn run_worker(cmd_rx: Receiver<SessionCommand>, emitter: EventEmitter) {
    let mut worker = Worker::new(emitter);
    loop {
        if worker.session.is_none() {
            // Disconnected: block with 0% CPU until a command arrives.
            match cmd_rx.recv() {
                Ok(cmd) => {
                    if !worker.handle_command(cmd) {
                        break;
                    }
                }
                Err(_) => {
                    worker.disconnect_all();
                    break;
                }
            }
        } else {
            // Drain all pending UI commands first before pumping the socket.
            let mut keep_running = true;
            loop {
                match cmd_rx.try_recv() {
                    Ok(cmd) => {
                        if !worker.handle_command(cmd) {
                            keep_running = false;
                            break;
                        }
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        worker.disconnect_all();
                        keep_running = false;
                        break;
                    }
                }
            }
            if !keep_running {
                break;
            }
            if worker.session.is_some() {
                worker.tick_connected();
            } else {
                // Just disconnected/failed: briefly wait on cmd_rx on next loop.
                match cmd_rx.recv_timeout(Duration::from_millis(1)) {
                    Ok(cmd) => {
                        if !worker.handle_command(cmd) {
                            break;
                        }
                    }
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => {
                        worker.disconnect_all();
                        break;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod draw_ui_tests {
    use super::*;

    const MAPPING: Mapping = Mapping {
        region: [-300.0, 50.0, 400.0, 300.0],
        frame: [200, 100],
    };

    fn ink(line: &str, shape: InkShape) -> Value {
        let events = ui_events_for_completed_draw_line(line, Some(MAPPING));
        let [SessionUiEvent::InkDrawn(draw)] = events.as_slice() else {
            panic!("{line}: {events:?}");
        };
        assert_eq!(draw.shape, shape);
        Value::Object(draw.params.clone())
    }

    #[test]
    fn scaled_rectangles_preserve_highlight_and_style() {
        let events = ui_events_for_completed_draw_line(r#"ink box 10 20 30 40 "Save" color=red keep"#, Some(MAPPING));
        assert_eq!(
            events,
            vec![SessionUiEvent::InkDrawn(InkDraw {
                shape: InkShape::Rect,
                params: json_map(json!({"x":-280.0,"y":110.0,"w":60.0,"h":120.0,"text":"Save"})),
                color: Some("red".into()),
                ttl_ms: None,
            })]
        );
        assert_eq!(
            ink("highlight 10 20 30 40", InkShape::Rect),
            json!({"highlight":true,"x":-280.0,"y":110.0,"w":60.0,"h":120.0,"text":null})
        );
        assert_eq!(
            ink("ellipse 10 20 30 40", InkShape::Circle),
            json!({"x":-280.0,"y":110.0,"w":60.0,"h":120.0,"text":null})
        );
    }

    #[test]
    fn scaled_circle_has_center_and_bounds() {
        assert_eq!(
            ink(r#"circle 50 30 10 "Here""#, InkShape::Circle),
            json!({"cx":-200.0,"cy":140.0,"r":20.0,"x":-220.0,"y":120.0,"w":40.0,"h":40.0,"text":"Here"})
        );
    }

    #[test]
    fn up_left_arrow_and_short_line_keep_ordered_endpoints() {
        assert_eq!(
            ink(r#"arrow 100 80 20 10 "Go""#, InkShape::Arrow),
            json!({"x1":-100.0,"y1":290.0,"x2":-260.0,"y2":80.0,"x":-100.0,"y":290.0,"w":160.0,"h":210.0,"text":"Go"})
        );
        assert_eq!(
            ink("line 100 80 100 79", InkShape::Line),
            json!({"x1":-100.0,"y1":290.0,"x2":-100.0,"y2":287.0,"x":-100.0,"y":290.0,"w":8.0,"h":8.0})
        );
    }

    #[test]
    fn scaled_badges_and_text_retain_their_kind() {
        assert_eq!(
            ink(r#"step 3 10 20 "Next""#, InkShape::Text),
            json!({"step":3,"x":-280.0,"y":110.0,"text":"Next"})
        );
        for kind in ["label", "card", "text"] {
            assert_eq!(
                ink(&format!(r#"{kind} 10 20 "Next""#), InkShape::Text),
                json!({"kind":kind,"x":-280.0,"y":110.0,"text":"Next"})
            );
        }
    }

    #[test]
    fn absent_or_zero_sized_frame_leaves_coordinates_alone() {
        for mapping in [
            None,
            Some(Mapping {
                frame: [0, 100],
                ..MAPPING
            }),
        ] {
            let events = ui_events_for_completed_draw_line("box 10 20 30 40", mapping);
            assert!(matches!(&events[..], [SessionUiEvent::InkDrawn(d)] if
                d.params == json_map(json!({"x":10.0,"y":20.0,"w":30.0,"h":40.0,"text":null}))));
        }
    }

    #[test]
    fn answer_command_emits_popover_answer_text() {
        let events = ui_events_for_completed_draw_line(
            r#"answer "The Build Code is CANOPY-26300 and the Local Port is 8765.""#,
            Some(MAPPING),
        );
        assert_eq!(
            events,
            vec![SessionUiEvent::AnswerText {
                text: "The Build Code is CANOPY-26300 and the Local Port is 8765.".to_string(),
                is_problem: false,
            }]
        );
    }

    #[test]
    fn clear_and_ink_clear_emit_overlay_clear() {
        for line in ["clear", "ink clear"] {
            let events = ui_events_for_completed_draw_line(line, None);
            assert_eq!(events.len(), 1, "{line}");
            assert!(
                matches!(&events[0], SessionUiEvent::InkDrawn(d) if d.shape == InkShape::Clear),
                "{line}: {events:?}"
            );
        }
    }
}
