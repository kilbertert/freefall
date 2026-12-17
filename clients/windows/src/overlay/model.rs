//! Companion Buddy 60 Hz physics model, Speech Bubble, Confirmation Pill with
//! strict injected-input guards, legacy Ink layer, and OwnWindows registry.
//!
//! Pure OS-neutral logic (unit tested on any OS). 1:1 port of macOS
//! `BuddyModel.swift`, `InjectedInput.swift`, `OwnWindows.swift`,
//! `CompanionNotice.fit`, and `OverlayPanel.dropsInjected`.

use std::collections::{BTreeMap, HashSet};
use std::f64::consts::PI;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use freefall_client_core::safety::EVENT_TAG as CORE_EVENT_TAG;

use super::flight::{Flight, Point, Rect, Size, polyline_point};
use super::theme::{BuddyState, Rgba, buddy, duration};

/// Tag stamped on every input event Freefall posts (`0x05C7_D1FE`).
pub const EVENT_TAG: i64 = CORE_EVENT_TAG;

/// Win32 virtual key constants used by confirmation-pill key handling.
pub const VK_ESCAPE: u32 = 0x1B;
pub const VK_RETURN: u32 = 0x0D;

/// Seconds a confirmation pill ignores any approval after appearing.
pub const APPROVE_SETTLE_SECS: f64 = 0.5;

/// How long Guide ink and point holds remain visible (seconds).
pub const GUIDE_INK_SECONDS: f64 = 6.0;

/// Default ink fade-out duration (seconds).
pub const DEFAULT_INK_FADE_SECS: f64 = 0.8;

/// Maximum legacy ink items kept on screen simultaneously.
pub const MAX_INK_ITEMS: usize = 24;

/// Auto-reset delay for `Error` and `Done` states (seconds).
pub const TERMINAL_STATE_RESET_SECS: f64 = 4.0;

/// Fit `text` onto a single line within `limit` characters (default 40),
/// cutting only at word boundaries (unless one word exceeds the limit),
/// stripping trailing `,;:-`, and appending `…`. Exact port of `CompanionNotice.fit`.
pub fn fit_notice(text: &str, limit: usize) -> String {
    let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.chars().count() <= limit {
        return normalized;
    }
    if limit == 0 {
        return String::new();
    }
    let mut out = String::new();
    let max_body = limit.saturating_sub(1);
    for word in normalized.split(' ') {
        let next_len = if out.is_empty() {
            word.chars().count()
        } else {
            out.chars().count() + 1 + word.chars().count()
        };
        if next_len > max_body {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    if out.is_empty() {
        out = normalized.chars().take(max_body).collect();
    }
    while let Some(last) = out.chars().last() {
        if matches!(last, ',' | ';' | ':' | '-') {
            out.pop();
        } else {
            break;
        }
    }
    out.push('…');
    out
}

/// Monotonic process clock in seconds (shared by [`InjectedInput`] and Win32 overlay).
pub fn monotonic_now() -> f64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
}

// ---------------------------------------------------------------------------
// InjectedInput: executor posting guard + EVENT_TAG check
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct InjectedState {
    active: usize,
    last_end: f64,
}

/// Tracks when Freefall itself is posting synthetic input, plus a `0.3 s`
/// grace window after each post completes so in-flight injected events can
/// never approve the confirmation pill.
#[derive(Debug)]
pub struct InjectedInput {
    state: Mutex<InjectedState>,
}

impl Default for InjectedInput {
    fn default() -> Self {
        Self::new()
    }
}

impl InjectedInput {
    /// Seconds after the executor finishes during which input still counts as Freefall's own.
    pub const GRACE_SECS: f64 = 0.3;

    pub fn new() -> Self {
        Self {
            state: Mutex::new(InjectedState {
                active: 0,
                last_end: f64::NEG_INFINITY,
            }),
        }
    }

    pub fn shared() -> &'static Self {
        static SHARED: OnceLock<InjectedInput> = OnceLock::new();
        SHARED.get_or_init(InjectedInput::new)
    }

    pub fn begin(&self) {
        if let Ok(mut s) = self.state.lock() {
            s.active = s.active.saturating_add(1);
        }
    }

    pub fn end(&self) {
        self.end_at(monotonic_now());
    }

    pub fn end_at(&self, now: f64) {
        if let Ok(mut s) = self.state.lock() {
            s.active = s.active.saturating_sub(1);
            s.last_end = now;
        }
    }

    /// True while an executor call is active or finished less than [`Self::GRACE_SECS`] ago.
    pub fn is_posting(&self) -> bool {
        self.is_posting_at(monotonic_now())
    }

    pub fn is_posting_at(&self, now: f64) -> bool {
        match self.state.lock() {
            Ok(s) => s.active > 0 || (now - s.last_end) < Self::GRACE_SECS,
            // Fail closed if the mutex is poisoned.
            Err(_) => true,
        }
    }

    /// True if a Win32 `dwExtraInfo` value carries Freefall's [`EVENT_TAG`].
    pub const fn is_ours(extra_info: usize) -> bool {
        (extra_info as i64) == EVENT_TAG
    }

    /// True if a signed tag value matches [`EVENT_TAG`].
    pub const fn is_ours_tag(tag: i64) -> bool {
        tag == EVENT_TAG
    }
}

/// Input event kinds filtered by the overlay window's `WndProc`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayInputKind {
    KeyDown,
    KeyUp,
    SysKeyDown,
    SysKeyUp,
    LeftMouseDown,
    LeftMouseUp,
    RightMouseDown,
    RightMouseUp,
    MiddleMouseDown,
    MiddleMouseUp,
    XMouseDown,
    XMouseUp,
    MouseMove,
    Other,
}

impl OverlayInputKind {
    /// True for key or mouse-button events that must be dropped when tagged with `EVENT_TAG`.
    pub const fn is_guarded_input(self) -> bool {
        matches!(
            self,
            Self::KeyDown
                | Self::KeyUp
                | Self::SysKeyDown
                | Self::SysKeyUp
                | Self::LeftMouseDown
                | Self::LeftMouseUp
                | Self::RightMouseDown
                | Self::RightMouseUp
                | Self::MiddleMouseDown
                | Self::MiddleMouseUp
                | Self::XMouseDown
                | Self::XMouseUp
        )
    }

    /// Classify a Win32 `WM_*` message code.
    pub const fn from_wm(msg: u32) -> Self {
        match msg {
            0x0100 => Self::KeyDown,         // WM_KEYDOWN
            0x0101 => Self::KeyUp,           // WM_KEYUP
            0x0104 => Self::SysKeyDown,      // WM_SYSKEYDOWN
            0x0105 => Self::SysKeyUp,        // WM_SYSKEYUP
            0x0200 => Self::MouseMove,       // WM_MOUSEMOVE
            0x0201 => Self::LeftMouseDown,   // WM_LBUTTONDOWN
            0x0202 => Self::LeftMouseUp,     // WM_LBUTTONUP
            0x0204 => Self::RightMouseDown,  // WM_RBUTTONDOWN
            0x0205 => Self::RightMouseUp,    // WM_RBUTTONUP
            0x0207 => Self::MiddleMouseDown, // WM_MBUTTONDOWN
            0x0208 => Self::MiddleMouseUp,   // WM_MBUTTONUP
            0x020B => Self::XMouseDown,      // WM_XBUTTONDOWN
            0x020C => Self::XMouseUp,        // WM_XBUTTONUP
            _ => Self::Other,
        }
    }
}

/// True if the overlay window MUST discard this input event immediately
/// (matching `OverlayPanel.dropsInjected`).
pub const fn drops_injected(kind: OverlayInputKind, extra_info: usize) -> bool {
    kind.is_guarded_input() && InjectedInput::is_ours(extra_info)
}

/// Compute the live injected-input refusal reason, or `None` if input is clean.
pub fn live_injected_reason(
    current_event_tag: Option<i64>,
    injected: &InjectedInput,
    now: f64,
) -> Option<&'static str> {
    if current_event_tag.is_some_and(InjectedInput::is_ours_tag) {
        return Some("the event was posted by Freefall");
    }
    if injected.is_posting_at(now) {
        return Some("Freefall was posting input");
    }
    None
}

// ---------------------------------------------------------------------------
// OwnWindows: thread-safe click-through & taking-clicks region registry
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct OwnWindowsSnapshot {
    pub click_through: HashSet<isize>,
    pub taking_clicks: Vec<Rect>,
}

#[derive(Debug)]
struct OwnWindowsState {
    click_through: HashSet<isize>,
    taking_clicks: BTreeMap<String, Vec<Rect>>,
    draw_windows: Vec<isize>,
    draw_visible: bool,
}

/// Thread-safe registry of Freefall's overlay windows, click-through state,
/// active click-taking regions (`"pill"`, `"drawings"`), and drawing visibility.
/// Exact port of macOS `OwnWindows.swift`.
#[derive(Debug)]
pub struct OwnWindows {
    state: Mutex<OwnWindowsState>,
}

impl Default for OwnWindows {
    fn default() -> Self {
        Self::new()
    }
}

impl OwnWindows {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(OwnWindowsState {
                click_through: HashSet::new(),
                taking_clicks: BTreeMap::new(),
                draw_windows: Vec::new(),
                draw_visible: true,
            }),
        }
    }

    pub fn shared() -> &'static Self {
        static SHARED: OnceLock<OwnWindows> = OnceLock::new();
        SHARED.get_or_init(OwnWindows::new)
    }

    /// Record whether window `hwnd` ignores mouse events right now.
    /// Zero/null handles are ignored.
    pub fn set_click_through(&self, hwnd: isize, ignores_mouse_events: bool) {
        if hwnd == 0 {
            return;
        }
        if let Ok(mut s) = self.state.lock() {
            if ignores_mouse_events {
                s.click_through.insert(hwnd);
            } else {
                s.click_through.remove(&hwnd);
            }
        }
    }

    /// Record interactive regions in global DIPs for `source` (e.g. `"pill"` or `"drawings"`).
    pub fn set_taking_clicks(&self, source: impl Into<String>, rects: Vec<Rect>) {
        if let Ok(mut s) = self.state.lock() {
            let key = source.into();
            if rects.is_empty() {
                s.taking_clicks.remove(&key);
            } else {
                s.taking_clicks.insert(key, rects);
            }
        }
    }

    /// Convenience helper for the overlay pill: publishes `rect.inset_by(-2.0, -2.0)`
    /// under source `"pill"`, or clears `"pill"` when `None`.
    pub fn set_pill_rect(&self, pill_rect: Option<Rect>) {
        let rects = pill_rect.map(|r| vec![r.inset_by(-2.0, -2.0)]).unwrap_or_default();
        self.set_taking_clicks("pill", rects);
    }

    /// Snapshot of currently click-through window handles and all click-taking
    /// rects flattened in sorted source-key order.
    pub fn snapshot(&self) -> OwnWindowsSnapshot {
        match self.state.lock() {
            Ok(s) => OwnWindowsSnapshot {
                click_through: s.click_through.clone(),
                taking_clicks: s.taking_clicks.values().flat_map(|v| v.iter().copied()).collect(),
            },
            Err(_) => OwnWindowsSnapshot {
                click_through: HashSet::new(),
                taking_clicks: Vec::new(),
            },
        }
    }

    /// True if `point` falls inside any registered interactive region.
    pub fn takes_click_at(&self, point: Point) -> bool {
        match self.state.lock() {
            Ok(s) => s.taking_clicks.values().any(|v| v.iter().any(|r| r.contains(point))),
            Err(_) => false,
        }
    }

    /// Record the drawing layer's window handles and visibility preference.
    pub fn set_draw_windows(&self, ids: Vec<isize>, visible: bool) {
        if let Ok(mut s) = self.state.lock() {
            s.draw_windows = ids;
            s.draw_visible = visible;
        }
    }

    /// Read the drawing layer's window handles and visibility preference.
    pub fn draw_layer(&self) -> (Vec<isize>, bool) {
        match self.state.lock() {
            Ok(s) => (s.draw_windows.clone(), s.draw_visible),
            Err(_) => (Vec::new(), false),
        }
    }
}

/// Overlay window layer role governing `SetWindowDisplayAffinity` policy (§3.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OverlayLayerKind {
    /// Companion overlay (Buddy / Bubble / Confirm): excluded from capture
    /// (`WDA_EXCLUDEFROMCAPTURE`) by default even when drawings are visible;
    /// switches to `WDA_NONE` only when Settings > Privacy > "Let the model see Freefall"
    /// (`visible_to_capture`) is enabled.
    #[default]
    Companion,
    /// Drawing overlay: visible to capture (`WDA_NONE`) only when
    /// `drawings_visible && !private_mode`; otherwise `WDA_EXCLUDEFROMCAPTURE`.
    Drawing,
}

/// Win32 `SetWindowDisplayAffinity` policy for the drawing layer: exclude from
/// capture (`WDA_EXCLUDEFROMCAPTURE`) unless `drawings_visible && !private_mode`.
pub const fn should_exclude_from_capture(drawings_visible: bool, private_mode: bool) -> bool {
    !(drawings_visible && !private_mode)
}

/// Companion UI capture exclusion policy: exclude (`WDA_EXCLUDEFROMCAPTURE`)
/// unless Settings > Privacy > "Let the model see Freefall" is explicitly on.
pub const fn should_exclude_companion(visible_to_capture: bool) -> bool {
    !visible_to_capture
}

/// Unified capture exclusion decision for a window's [`OverlayLayerKind`].
pub const fn exclude_from_capture_for_layer(
    layer: OverlayLayerKind,
    visible_to_capture: bool,
    drawings_visible: bool,
    private_mode: bool,
) -> bool {
    match layer {
        OverlayLayerKind::Companion => should_exclude_companion(visible_to_capture),
        OverlayLayerKind::Drawing => should_exclude_from_capture(drawings_visible, private_mode),
    }
}

// ---------------------------------------------------------------------------
// Companion Buddy Model
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct TrailDot {
    pub id: usize,
    pub point: Point,
    pub size: f64,
    pub alpha: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Pose {
    pub tip: Point,
    pub tilt: f64,
    pub scale: f64,
    /// `0.0..=1.0` smooth breathing wave starting 2 s after the last state change.
    pub breath: f64,
    pub trail: Vec<TrailDot>,
    /// Horizontal shake offset in DIPs (error state).
    pub shake: f64,
    pub time: f64,
}

impl Default for Pose {
    fn default() -> Self {
        Self {
            tip: Point::ZERO,
            tilt: 0.0,
            scale: 1.0,
            breath: 0.0,
            trail: Vec::new(),
            shake: 0.0,
            time: 0.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BubbleStyle {
    Transcript,
    Say,
}

/// Speech or live transcript bubble anchored beside the Buddy.
#[derive(Debug, Clone, PartialEq)]
pub struct Bubble {
    pub text: String,
    pub style: BubbleStyle,
    pub start: f64,
}

impl Bubble {
    pub const CONTAINER_WIDTH: f64 = 264.0;
    pub const CONTAINER_HEIGHT: f64 = 140.0;
    pub const MAX_TEXT_WIDTH: f64 = 240.0 - 24.0;
    pub const LINE_LIMIT: usize = 4;
    pub const TAIL_LENGTH: f64 = 8.0;
    pub const TAIL_TIP_GAP: f64 = 16.0;
    pub const EDGE_GAP: f64 = 24.0;

    pub fn char_count(&self) -> usize {
        self.text.chars().count()
    }

    pub fn word_count(&self) -> usize {
        self.text.split(' ').filter(|s| !s.is_empty()).count()
    }

    /// Type-on reveal duration: `min(0.9, 0.022 * chars)`.
    pub fn typed_duration(&self) -> f64 {
        (0.022 * self.char_count() as f64).min(0.9)
    }

    /// Reading hold duration after reveal completes: `3.0 + 0.04 * words`.
    pub fn hold_duration(&self) -> f64 {
        3.0 + 0.04 * self.word_count() as f64
    }

    /// Characters visible at `time` (`22 ms/char` capped at `0.9 s` for `Say`; all for `Transcript`).
    pub fn visible_chars(&self, time: f64) -> usize {
        let count = self.char_count();
        if self.style != BubbleStyle::Say {
            return count;
        }
        let elapsed = time - self.start;
        if elapsed <= 0.0 {
            return 0;
        }
        if elapsed >= self.typed_duration() {
            return count;
        }
        let per = (0.9 / (count.max(1) as f64)).min(0.022);
        ((elapsed / per).floor() as usize).min(count)
    }

    /// Prefix of `text` visible at `time`.
    pub fn visible_text(&self, time: f64) -> &str {
        let n = self.visible_chars(time);
        match self.text.char_indices().nth(n) {
            Some((byte_idx, _)) => &self.text[..byte_idx],
            None => &self.text,
        }
    }

    pub fn fade_start(&self) -> f64 {
        self.start + self.typed_duration() + self.hold_duration()
    }

    pub fn expired(&self, time: f64) -> bool {
        self.style == BubbleStyle::Say && time > self.fade_start() + duration::SLOW
    }

    pub fn opacity(&self, time: f64) -> f64 {
        if self.style != BubbleStyle::Say {
            return 1.0;
        }
        let fade_start = self.fade_start();
        if time < fade_start {
            1.0
        } else {
            (1.0 - (time - fade_start) / duration::SLOW).max(0.0)
        }
    }

    /// Upward fade drift: `-4 * (1 - opacity)`.
    pub fn y_offset(&self, time: f64) -> f64 {
        -4.0 * (1.0 - self.opacity(time))
    }

    /// Blinking transcript caret (`1.0 s` period, `0.5` duty cycle).
    pub fn caret_visible(&self, time: f64) -> bool {
        self.style == BubbleStyle::Transcript && time.rem_euclid(1.0) < 0.5
    }

    /// Returns `true` when the bubble flips to the LEFT of the Buddy because
    /// placing it on the right would overflow the screen edge.
    pub fn flips_left(buddy_center_x: f64, screen_width: f64) -> bool {
        buddy_center_x + Self::EDGE_GAP + 240.0 > screen_width
    }

    /// True when the speech bubble tail points left (toward a Buddy on its left).
    pub fn tail_on_left(buddy_center_x: f64, screen_width: f64) -> bool {
        !Self::flips_left(buddy_center_x, screen_width)
    }

    /// Screen-local bounding box and tail orientation for this bubble.
    pub fn layout(buddy_center_local: Point, screen_size: Size) -> BubbleLayout {
        let flipped = Self::flips_left(buddy_center_local.x, screen_size.width);
        let tail_on_left = !flipped;
        let w = Self::CONTAINER_WIDTH;
        let h = Self::CONTAINER_HEIGHT;
        let cx = if flipped {
            buddy_center_local.x - Self::TAIL_TIP_GAP - w * 0.5
        } else {
            buddy_center_local.x + Self::TAIL_TIP_GAP + w * 0.5
        };
        BubbleLayout {
            container: Rect::new(cx - w * 0.5, buddy_center_local.y - h * 0.5, w, h),
            tail_on_left,
            flipped,
        }
    }
}

/// Screen-local layout geometry for a [`Bubble`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BubbleLayout {
    pub container: Rect,
    pub tail_on_left: bool,
    pub flipped: bool,
}

/// Pending user confirmation shown as a countdown pill beneath the Buddy.
#[derive(Debug, Clone, PartialEq)]
pub struct Confirm {
    pub id: String,
    pub summary: String,
    pub total: f64,
    pub start: f64,
    pub paused_for: f64,
    pub hover_start: Option<f64>,
}

impl Confirm {
    pub const HEIGHT: f64 = 34.0;
    pub const RING_SIZE: f64 = 22.0;
    pub const RING_STROKE: f64 = 2.2;

    pub fn remaining(&self, time: f64) -> f64 {
        let hover_elapsed = self.hover_start.map_or(0.0, |h| time - h);
        let paused = self.paused_for + hover_elapsed;
        (self.total - (time - self.start - paused)).max(0.0)
    }

    pub fn display_seconds(&self, time: f64) -> u64 {
        self.remaining(time).ceil().max(0.0) as u64
    }

    pub fn is_hovering(&self) -> bool {
        self.hover_start.is_some()
    }
}

/// Who answered the confirmation pill; logged with every approval.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmSource {
    Click,
    Key,
    Accessibility,
    Program,
}

impl ConfirmSource {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Click => "click",
            Self::Key => "key",
            Self::Accessibility => "accessibility action",
            Self::Program => "program",
        }
    }
}

/// Result of attempting to answer a confirmation pill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfirmOutcome {
    NoPending,
    Approved { id: String, source: ConfirmSource },
    Declined { id: String },
    Ignored { id: String, reason: String },
}

/// Emitted confirmation reply event (consumed by the session).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmReply {
    pub id: String,
    pub approved: bool,
}

/// Key event outcome on the overlay confirmation pill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmKeyOutcome {
    DroppedInjected,
    Cancelled,
    Ignored,
}

/// Legacy `ink.draw` shapes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InkShape {
    Circle,
    Highlight,
    Arrow,
    Label,
    Text,
    Rect,
}

impl InkShape {
    pub fn parse(s: &str) -> Self {
        match s {
            "circle" => Self::Circle,
            "highlight" => Self::Highlight,
            "arrow" => Self::Arrow,
            "label" => Self::Label,
            "text" => Self::Text,
            _ => Self::Rect,
        }
    }

    /// All shapes except `Label` are clipped to `Ink.clip` rects.
    pub const fn respects_clip(self) -> bool {
        !matches!(self, Self::Label)
    }
}

/// A legacy `ink.draw` annotation (`6.0 s` hold, `0.8 s` fade, max `24`).
#[derive(Debug, Clone, PartialEq)]
pub struct Ink {
    pub id: u64,
    pub shape: InkShape,
    pub rect: Rect,
    pub color: Rgba,
    pub until: f64,
    pub text: Option<String>,
    pub end: Option<Point>,
    pub clip: Option<Vec<Rect>>,
    pub fade: f64,
}

impl Ink {
    pub fn new(shape: InkShape, rect: Rect, color: Rgba, now: f64, ttl_s: Option<f64>) -> Self {
        Self {
            id: 0,
            shape,
            rect,
            color,
            until: now + ttl_s.unwrap_or(GUIDE_INK_SECONDS),
            text: None,
            end: None,
            clip: None,
            fade: DEFAULT_INK_FADE_SECS,
        }
    }

    pub fn opacity(&self, t: f64) -> f64 {
        if self.fade <= 0.0 {
            if t < self.until { 1.0 } else { 0.0 }
        } else {
            ((self.until - t) / self.fade).clamp(0.0, 1.0)
        }
    }
}

/// Expanding click-landing ripple at `point`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Ripple {
    pub point: Point,
    pub time: f64,
}

impl Ripple {
    pub const DURATION_SECS: f64 = 0.6;
    pub const BASE_DIAMETER: f64 = 26.0;
    pub const STROKE_WIDTH: f64 = 2.0;

    /// `(scale, opacity)` at `now`.
    pub fn params(&self, now: f64) -> (f64, f64) {
        let k = ((now - self.time) / Self::DURATION_SECS).max(0.0);
        let scale = 0.4 + 1.2 * k;
        let opacity = (0.7 * (1.0 - k)).max(0.0);
        (scale, opacity)
    }
}

/// Listening mic ring render parameters at the current frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MicRingParams {
    pub primary_scale: f64,
    pub primary_opacity: f64,
    pub secondary: Option<(f64, f64)>,
}

/// Done burst ring render parameters when active (`elapsed < 0.6`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BurstParams {
    pub scale: f64,
    pub opacity: f64,
}

/// Interactive hit regions of the active pill in global DIPs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PillLayout {
    Confirm {
        frame: Rect,
        ring_center: Point,
        divider_x: f64,
        cancel_btn: Rect,
        now_btn: Rect,
    },
    Label {
        frame: Rect,
        dot_center: Point,
        stop_btn: Rect,
    },
}

impl PillLayout {
    pub const fn frame(self) -> Rect {
        match self {
            Self::Confirm { frame, .. } | Self::Label { frame, .. } => frame,
        }
    }
}

/// Hit-test target inside the overlay pill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PillHit {
    ConfirmCancel,
    ConfirmNow,
    ConfirmBody,
    LabelStop,
    LabelBody,
}

#[derive(Debug, Clone)]
struct TracePath {
    points: Vec<Point>,
    start: f64,
    duration: f64,
}

/// Throttled screen-reader announcement log (`Announcer` in `BuddyModel.swift`).
#[derive(Debug, Clone, PartialEq)]
pub struct Announcement {
    pub text: String,
    pub high: bool,
    pub time: f64,
}

/// Complete 60 Hz state machine and physics simulation for the Companion Buddy.
#[derive(Debug)]
pub struct BuddyModel {
    pub state: BuddyState,
    pub label_text: String,
    pub pose: Pose,
    pub bubble: Option<Bubble>,
    pub confirm: Option<Confirm>,
    pub mic_level: f64,
    pub ink: Vec<Ink>,
    pub visible: bool,
    pub burst_start: Option<f64>,
    pub ripple: Option<Ripple>,
    pub follow_pointer: bool,
    pub speed: buddy::Speed,
    pub reduce_motion: bool,
    pub pill_rect: Option<Rect>,

    flight: Option<Flight>,
    flight_ripples: bool,
    previewing: bool,
    hold_until: Option<f64>,
    trace_path: Option<TracePath>,
    landing_due: Vec<(f64, u64)>,
    next_landing_id: u64,
    next_ink_id: u64,
    velocity: Point,
    last_advance: Option<f64>,
    last_state_change: f64,
    error_start: Option<f64>,
    state_reset: Option<f64>,
    raw_level: f64,
    last_announcement: Option<f64>,

    /// Confirmation replies emitted since last drain.
    confirm_replies: Vec<ConfirmReply>,
    /// Landing callback tokens that fired since last drain.
    fired_landings: Vec<u64>,
    /// Audit log lines (approvals and refused approvals with source).
    logs: Vec<String>,
    /// Screen-reader announcements emitted since last drain.
    announcements: Vec<Announcement>,
}

impl Default for BuddyModel {
    fn default() -> Self {
        Self::new(Point::ZERO, 0.0)
    }
}

impl BuddyModel {
    pub fn new(initial_pointer: Point, now: f64) -> Self {
        let pose = Pose {
            tip: Point::new(
                initial_pointer.x + buddy::REST_OFFSET.0,
                initial_pointer.y + buddy::REST_OFFSET.1,
            ),
            time: now,
            ..Default::default()
        };
        Self {
            state: BuddyState::Idle,
            label_text: String::new(),
            pose,
            bubble: None,
            confirm: None,
            mic_level: 0.0,
            ink: Vec::new(),
            visible: true,
            burst_start: None,
            ripple: None,
            follow_pointer: true,
            speed: buddy::Speed::Normal,
            reduce_motion: false,
            pill_rect: None,
            flight: None,
            flight_ripples: true,
            previewing: false,
            hold_until: None,
            trace_path: None,
            landing_due: Vec::new(),
            next_landing_id: 1,
            next_ink_id: 1,
            velocity: Point::ZERO,
            last_advance: None,
            last_state_change: now,
            error_start: None,
            state_reset: None,
            raw_level: 0.0,
            last_announcement: None,
            confirm_replies: Vec::new(),
            fired_landings: Vec::new(),
            logs: Vec::new(),
            announcements: Vec::new(),
        }
    }

    pub fn flight(&self) -> Option<Flight> {
        self.flight
    }

    pub fn is_previewing(&self) -> bool {
        self.previewing
    }

    pub fn hold_until(&self) -> Option<f64> {
        self.hold_until
    }

    pub fn velocity(&self) -> Point {
        self.velocity
    }

    pub fn drain_confirm_replies(&mut self) -> Vec<ConfirmReply> {
        std::mem::take(&mut self.confirm_replies)
    }

    pub fn drain_fired_landings(&mut self) -> Vec<u64> {
        std::mem::take(&mut self.fired_landings)
    }

    pub fn logs(&self) -> &[String] {
        &self.logs
    }

    pub fn take_logs(&mut self) -> Vec<String> {
        std::mem::take(&mut self.logs)
    }

    pub fn drain_announcements(&mut self) -> Vec<Announcement> {
        std::mem::take(&mut self.announcements)
    }

    /// Global center of the Drop body (`tip + tip_to_center`).
    pub fn body_center(&self) -> Point {
        Point::new(
            self.pose.tip.x + buddy::TIP_TO_CENTER.0,
            self.pose.tip.y + buddy::TIP_TO_CENTER.1,
        )
    }

    fn announce(&mut self, text: String, high: bool, now: f64) {
        let allowed = high || self.last_announcement.is_none_or(|last| now - last > 1.5);
        if allowed {
            self.last_announcement = Some(now);
            self.announcements.push(Announcement { text, high, time: now });
        }
    }

    // -----------------------------------------------------------------------
    // State transitions & labels
    // -----------------------------------------------------------------------

    /// Handle `computer.label.updated` obeying the resting-label rule:
    /// `"Listening"` renders as `"Idle"` whenever `!microphone_capturing`.
    pub fn set_protocol_label(&mut self, label: &str, detail: Option<&str>, microphone_capturing: bool, now: f64) {
        let s = BuddyState::from_protocol_label(label, microphone_capturing);
        let text = match s {
            BuddyState::Working => detail.unwrap_or(label).chars().take(28).collect(),
            BuddyState::Idle => String::new(),
            _ => label.to_string(),
        };
        self.set_state(s, Some(text), now, Point::ZERO);
    }

    /// Direct label mapping (`BuddyModel.setLabel(_:detail:)`).
    pub fn set_label(&mut self, label: &str, detail: Option<&str>, now: f64) {
        self.set_protocol_label(label, detail, true, now);
    }

    pub fn set_state(&mut self, next: BuddyState, text: Option<String>, now: f64, pointer: Point) {
        let changed = next != self.state;
        self.state = next;
        self.label_text = text.unwrap_or_else(|| next.word().to_string());
        if changed {
            self.last_state_change = now;
            let spoken = if self.label_text.is_empty() {
                "idle"
            } else {
                &self.label_text
            };
            self.announce(format!("Freefall is {spoken}"), false, now);
        }
        self.error_start = (next == BuddyState::Error).then_some(now);
        if next == BuddyState::Done {
            self.burst_start = Some(now);
        }
        self.state_reset =
            matches!(next, BuddyState::Error | BuddyState::Done).then_some(now + TERMINAL_STATE_RESET_SECS);
        if next != BuddyState::Waiting
            && let Some(c) = self.confirm.take()
        {
            // Never drop a pending confirmation silently: leaving `.waiting` answers no.
            self.cancel_preview(pointer, now);
            self.confirm_replies.push(ConfirmReply {
                id: c.id,
                approved: false,
            });
        }
    }

    /// Show a plain error message capped at 40 chars without mid-word truncation.
    pub fn show_error(&mut self, text: &str, now: f64) {
        self.set_state(BuddyState::Error, Some(fit_notice(text, 40)), now, Point::ZERO);
    }

    pub fn say(&mut self, text: impl Into<String>, now: f64) {
        self.bubble = Some(Bubble {
            text: text.into(),
            style: BubbleStyle::Say,
            start: now,
        });
    }

    pub fn transcript(&mut self, text: impl Into<String>, now: f64) {
        self.bubble = Some(Bubble {
            text: text.into(),
            style: BubbleStyle::Transcript,
            start: now,
        });
    }

    pub fn clear_bubble(&mut self) {
        self.bubble = None;
    }

    // -----------------------------------------------------------------------
    // Confirmation Pill & anti-injection guard
    // -----------------------------------------------------------------------

    /// Why an approval does not count, or `None` when allowed.
    pub fn approval_refusal(since_shown: f64, injected_reason: Option<&str>) -> Option<String> {
        if since_shown < APPROVE_SETTLE_SECS {
            return Some(format!(
                "it came less than {APPROVE_SETTLE_SECS} s after the pill appeared"
            ));
        }
        injected_reason.map(str::to_string)
    }

    pub fn request_confirm(&mut self, id: impl Into<String>, summary: impl Into<String>, countdown_s: f64, now: f64) {
        let summary = summary.into();
        let total = countdown_s.max(1.0);
        self.confirm = Some(Confirm {
            id: id.into(),
            summary: summary.clone(),
            total,
            start: now,
            paused_for: 0.0,
            hover_start: None,
        });
        self.set_state(BuddyState::Waiting, Some("Waiting for you".into()), now, Point::ZERO);
        self.announce(
            format!(
                "Freefall wants to {} in {} seconds",
                summary.to_lowercase(),
                countdown_s as i64
            ),
            true,
            now,
        );
    }

    /// Answer the active confirmation pill.
    ///
    /// A "no" (`approved == false`) always counts.
    /// A "yes" (`approved == true`) counts ONLY after `APPROVE_SETTLE_SECS` (`0.5 s`)
    /// AND when `injected_reason` is `None` (neither `EVENT_TAG` nor `InjectedInput::is_posting`).
    pub fn answer_confirm(
        &mut self,
        approved: bool,
        source: ConfirmSource,
        now: f64,
        injected_reason: Option<&str>,
        pointer: Point,
    ) -> ConfirmOutcome {
        let Some(c) = self.confirm.clone() else {
            return ConfirmOutcome::NoPending;
        };
        if approved {
            if let Some(why) = Self::approval_refusal(now - c.start, injected_reason) {
                self.logs.push(format!(
                    "confirmation {}: approval by {} ignored: {why}",
                    c.id,
                    source.as_str()
                ));
                return ConfirmOutcome::Ignored { id: c.id, reason: why };
            }
            self.logs
                .push(format!("confirmation {} approved ({})", c.id, source.as_str()));
        }
        self.confirm = None;
        if !approved {
            self.cancel_preview(pointer, now);
        }
        self.confirm_replies.push(ConfirmReply {
            id: c.id.clone(),
            approved,
        });
        self.set_state(
            if approved {
                BuddyState::Working
            } else {
                BuddyState::Idle
            },
            None,
            now,
            pointer,
        );
        if approved {
            ConfirmOutcome::Approved { id: c.id, source }
        } else {
            ConfirmOutcome::Declined { id: c.id }
        }
    }

    /// Handle a key press directed at the confirmation pill.
    ///
    /// - Input tagged with `EVENT_TAG` is dropped unconditionally.
    /// - `Esc` (`VK_ESCAPE`) cancels the pill.
    /// - `Return` (`VK_RETURN`) NEVER approves (prevents agent-typed Enter from self-approving).
    pub fn handle_confirm_key(&mut self, vk: u32, extra_info: usize, now: f64, pointer: Point) -> ConfirmKeyOutcome {
        if InjectedInput::is_ours(extra_info) {
            return ConfirmKeyOutcome::DroppedInjected;
        }
        if vk == VK_ESCAPE && self.confirm.is_some() {
            let _ = self.answer_confirm(false, ConfirmSource::Key, now, None, pointer);
            return ConfirmKeyOutcome::Cancelled;
        }
        // Explicitly refuse VK_RETURN and any other key from approving.
        ConfirmKeyOutcome::Ignored
    }

    /// Pause/resume the confirmation countdown while the cursor hovers over the pill.
    pub fn hover_confirm(&mut self, inside: bool, now: f64) {
        let Some(c) = self.confirm.as_mut() else {
            return;
        };
        if inside && c.hover_start.is_none() {
            c.hover_start = Some(now);
        } else if !inside && let Some(h) = c.hover_start.take() {
            c.paused_for += (now - h).max(0.0);
        }
    }

    // -----------------------------------------------------------------------
    // Mic, Ink, Flights, Preview, Trace
    // -----------------------------------------------------------------------

    pub fn set_mic_level(&mut self, level: f64) {
        self.raw_level = level.clamp(0.0, 1.0);
    }

    pub fn draw_ink(&mut self, mut item: Ink) -> u64 {
        let id = self.next_ink_id;
        self.next_ink_id += 1;
        item.id = id;
        self.ink.push(item);
        if self.ink.len() > MAX_INK_ITEMS {
            let excess = self.ink.len() - MAX_INK_ITEMS;
            self.ink.drain(0..excess);
        }
        id
    }

    pub fn clear_ink(&mut self) {
        self.ink.clear();
        self.hold_until = None;
        self.trace_path = None;
    }

    /// Guide: fly to `target` and stay parked there for `hold_s` seconds.
    pub fn point_to(&mut self, target: Point, hold_s: f64, now: f64) {
        self.fly(target, now);
        let dur = self.flight.map_or(0.0, |f| f.duration);
        self.hold_until = Some(now + hold_s + dur);
    }

    /// Gate preview flight: flies to `target` with `flight_ripples = false`, `previewing = true`.
    pub fn preview(&mut self, target: Point, now: f64) {
        self.fly(target, now);
        self.flight_ripples = false;
        self.previewing = true;
    }

    /// Cancel an active preview flight and glide back to `pointer + REST_OFFSET` with no ripple.
    pub fn cancel_preview(&mut self, pointer: Point, now: f64) {
        if !self.previewing {
            return;
        }
        self.previewing = false;
        self.hold_until = None;
        let home = Point::new(pointer.x + buddy::REST_OFFSET.0, pointer.y + buddy::REST_OFFSET.1);
        self.pose.trail.clear();
        self.pose.tilt = 0.0;
        self.pose.scale = 1.0;
        if self.reduce_motion {
            self.pose.tip = home;
            self.flight = None;
        } else {
            self.flight = Some(Flight::plan(self.pose.tip, home, now, self.speed));
        }
        self.flight_ripples = false;
    }

    /// Fly the Drop tip to `target` (normal flight, ripples on landing).
    pub fn fly(&mut self, target: Point, now: f64) {
        self.hold_until = None;
        self.previewing = false;
        self.flight_ripples = true;
        if self.reduce_motion {
            self.pose.tip = target;
            self.flight = None;
            return;
        }
        self.flight = Some(Flight::plan(self.pose.tip, target, now, self.speed));
    }

    /// Fly to `target` and schedule a landing token `50 ms` after landing
    /// (`150 ms` under `reduce_motion`). Returns the token ID.
    pub fn fly_with_landing(&mut self, target: Point, now: f64) -> u64 {
        self.fly(target, now);
        let id = self.next_landing_id;
        self.next_landing_id += 1;
        let due = if let Some(f) = self.flight {
            f.start_time + f.duration + 0.05
        } else {
            now + 0.15
        };
        self.landing_due.push((due, id));
        id
    }

    /// Fly to the start of `points` and trace along them for `duration` seconds.
    /// Returns seconds until tracing begins (`0.0` under `reduce_motion` or empty path).
    pub fn trace(&mut self, points: Vec<Point>, duration: f64, now: f64) -> f64 {
        let Some(&first) = points.first() else {
            return 0.0;
        };
        if self.reduce_motion {
            return 0.0;
        }
        self.fly(first, now);
        let begin = self.flight.map_or(now, |f| f.start_time + f.duration) + 0.05;
        self.trace_path = Some(TracePath {
            points,
            start: begin,
            duration,
        });
        self.hold_until = Some(begin + duration + 1.5);
        begin - now
    }

    pub fn click_ripple(&mut self, point: Point, now: f64) {
        self.ripple = Some(Ripple { point, time: now });
    }

    // -----------------------------------------------------------------------
    // Derived animation helpers for rendering
    // -----------------------------------------------------------------------

    /// Listening mic rings parameters (`BuddyView`).
    pub fn mic_rings(&self) -> Option<MicRingParams> {
        if self.state != BuddyState::Listening {
            return None;
        }
        let lv = self.mic_level;
        if self.reduce_motion {
            Some(MicRingParams {
                primary_scale: 1.3,
                primary_opacity: 0.2 + lv * 0.5,
                secondary: None,
            })
        } else {
            Some(MicRingParams {
                primary_scale: 1.0 + lv * 0.9,
                primary_opacity: 0.55,
                secondary: Some((1.3 + lv * 1.3, 0.22)),
            })
        }
    }

    /// Done burst ring parameters when `burst_start` is active (`elapsed < 0.6 s`).
    pub fn done_burst(&self, now: f64) -> Option<BurstParams> {
        let b = now - self.burst_start?;
        if !(0.0..0.6).contains(&b) {
            return None;
        }
        Some(BurstParams {
            scale: 0.6 + 1.6 * (b / 0.6),
            opacity: 0.5 * (1.0 - b / 0.6),
        })
    }

    /// Shimmer sweep x-offset in `[-24, +24]` over a `1.1 s` period (`Thinking` state).
    pub fn shimmer_offset(time: f64) -> f64 {
        let phase = time.rem_euclid(1.1) / 1.1;
        -24.0 + 48.0 * phase
    }

    // -----------------------------------------------------------------------
    // 60 Hz frame step
    // -----------------------------------------------------------------------

    /// Advance physics, timers, animations, and expirations by one frame.
    pub fn advance(&mut self, pointer: Point, now: f64) {
        let dt = match self.last_advance {
            None => 1.0 / 60.0,
            Some(prev) => (now - prev).clamp(0.0, 0.05),
        };
        self.last_advance = Some(now);
        self.pose.time = now;

        // Mic level: 40 ms attack, 180 ms release.
        let tau = if self.raw_level > self.mic_level { 0.04 } else { 0.18 };
        let lv = self.mic_level + (self.raw_level - self.mic_level) * (1.0 - (-dt / tau).exp());
        if (lv - self.mic_level).abs() > 0.002 {
            self.mic_level = lv;
        }

        // Trajectory: trace -> flight -> idle spring follow.
        let flight_done = self.flight.is_none_or(|f| f.finished(now));
        if let Some(tr) = self.trace_path.clone()
            && now >= tr.start
            && flight_done
        {
            self.flight = None;
            let done = now >= tr.start + tr.duration;
            let next_tip = if done {
                tr.points.last().copied()
            } else {
                polyline_point(&tr.points, (now - tr.start) / tr.duration.max(0.01))
            };
            if let Some(pt) = next_tip {
                self.pose.tip = pt;
            }
            self.pose.trail.clear();
            self.pose.tilt = 0.0;
            self.pose.scale = 1.0;
            if done {
                self.trace_path = None;
            }
        } else if let Some(f) = self.flight {
            let pz = f.pose(now);
            self.pose.tip = pz.point;
            self.pose.tilt = pz.tilt;
            self.pose.scale = pz.scale;
            self.pose.trail = f
                .trail(now)
                .into_iter()
                .enumerate()
                .map(|(id, s)| TrailDot {
                    id,
                    point: s.point,
                    size: s.diameter,
                    alpha: s.alpha,
                })
                .collect();
            if f.finished(now) {
                self.flight = None;
                self.pose.trail.clear();
                self.pose.tilt = 0.0;
                self.pose.scale = 1.0;
                if self.flight_ripples {
                    self.click_ripple(f.end, now);
                }
            }
        } else if self.follow_pointer
            && self.state != BuddyState::Working
            && self.state != BuddyState::Waiting
            && self.hold_until.is_none_or(|h| now >= h)
        {
            // Spring toward pointer + rest offset: k = 120, damp = 2 * sqrt(120) * 0.72.
            let target = Point::new(pointer.x + buddy::REST_OFFSET.0, pointer.y + buddy::REST_OFFSET.1);
            let k = buddy::SPRING_K;
            let damp = buddy::spring_damping();
            let ax = k * (target.x - self.pose.tip.x) - damp * self.velocity.x;
            let ay = k * (target.y - self.pose.tip.y) - damp * self.velocity.y;
            self.velocity.x += ax * dt;
            self.velocity.y += ay * dt;
            self.pose.tip.x += self.velocity.x * dt;
            self.pose.tip.y += self.velocity.y * dt;
            self.pose.trail.clear();
        }

        // Fire due landing callbacks.
        if !self.landing_due.is_empty() {
            let mut remaining = Vec::with_capacity(self.landing_due.len());
            for (due, id) in self.landing_due.drain(..) {
                if due <= now {
                    self.fired_landings.push(id);
                } else {
                    remaining.push((due, id));
                }
            }
            self.landing_due = remaining;
        }

        // Idle breathing: begins 2 s after the last state change.
        if !self.reduce_motion && self.flight.is_none() && (now - self.last_state_change) > 2.0 {
            self.pose.breath =
                (1.0 - (2.0 * PI * (now - self.last_state_change - 2.0) / buddy::BREATH_PERIOD).cos()) * 0.5;
        } else {
            self.pose.breath = 0.0;
        }

        // Error horizontal shake: 3 cycles, 6 pt decaying sine over 0.4 s.
        if let Some(e) = self.error_start
            && now - e < 0.4
            && now >= e
            && !self.reduce_motion
        {
            let frac = (now - e) / 0.4;
            self.pose.shake = 6.0 * (frac * 3.0 * 2.0 * PI).sin() * (1.0 - frac);
        } else {
            self.pose.shake = 0.0;
        }

        // Auto-reset Error / Done after 4.0 s.
        if let Some(r) = self.state_reset
            && now > r
        {
            self.state_reset = None;
            self.set_state(BuddyState::Idle, Some(String::new()), now, pointer);
        }

        // Bubble expiration.
        if let Some(b) = &self.bubble
            && b.expired(now)
        {
            self.bubble = None;
        }

        // Confirmation timeout -> decline (never auto-approve).
        if let Some(c) = &self.confirm
            && c.remaining(now) <= 0.0
        {
            let _ = self.answer_confirm(false, ConfirmSource::Program, now, None, pointer);
        }

        // Prune expired ink.
        self.ink.retain(|i| i.until >= now);

        // Release guide point hold.
        if let Some(h) = self.hold_until
            && now >= h
        {
            self.hold_until = None;
            self.velocity = Point::ZERO;
        }

        // Clear finished ripple and done burst.
        if let Some(r) = self.ripple
            && now - r.time > Ripple::DURATION_SECS
        {
            self.ripple = None;
        }
        if let Some(b) = self.burst_start
            && now - b > 0.7
        {
            self.burst_start = None;
        }
    }

    // -----------------------------------------------------------------------
    // Pill layout & interactive hit-testing (shared by renderer & Win32 WndProc)
    // -----------------------------------------------------------------------

    /// Compute the exact pill layout in global DIPs using `measure_text_width`
    /// for proportional string widths (size in DIPs -> width in DIPs).
    pub fn pill_layout_with<F>(&self, screen: Rect, measure: F) -> Option<PillLayout>
    where
        F: Fn(&str, f64) -> f64,
    {
        if !self.visible {
            return None;
        }
        let center = self.body_center();
        let pill_cy = center.y + buddy::PILL_GAP + 15.0;

        if let Some(c) = &self.confirm {
            let secs = c.display_seconds(self.pose.time);
            let in_text = format!("in {secs} s");
            let summary_w = measure(&c.summary, 12.0).min(240.0);
            let in_w = measure(&in_text, 12.0);
            let cancel_w = measure("Cancel", 12.0) + 18.0;
            let now_w = measure("Now", 12.0) + 18.0;
            // Leading 6 + ring 22 + 8 + summary + 8 + "in N s" + 8 + divider 0.5 + 8 + Cancel + 8 + Now + trailing 6
            let total_w = 6.0 + 22.0 + 8.0 + summary_w + 8.0 + in_w + 8.0 + 1.0 + 8.0 + cancel_w + 8.0 + now_w + 6.0;
            let h = Confirm::HEIGHT;
            let x =
                (center.x - total_w * 0.5).clamp(screen.x + 8.0, (screen.max_x() - total_w - 8.0).max(screen.x + 8.0));
            let y = (pill_cy - h * 0.5).clamp(screen.y + 8.0, (screen.max_y() - h - 8.0).max(screen.y + 8.0));
            let frame = Rect::new(x, y, total_w, h);
            let ring_center = Point::new(x + 6.0 + 11.0, y + h * 0.5);
            let divider_x = x + 6.0 + 22.0 + 8.0 + summary_w + 8.0 + in_w + 8.0;
            let btn_y = y + (h - 22.0) * 0.5;
            let cancel_x = divider_x + 1.0 + 8.0;
            let cancel_btn = Rect::new(cancel_x, btn_y, cancel_w, 22.0);
            let now_btn = Rect::new(cancel_x + cancel_w + 8.0, btn_y, now_w, 22.0);
            return Some(PillLayout::Confirm {
                frame,
                ring_center,
                divider_x,
                cancel_btn,
                now_btn,
            });
        }

        if self.state != BuddyState::Idle && !self.label_text.is_empty() {
            let text_w = measure(&self.label_text, 12.0);
            // Leading 10 + dot 6 + 7 + text + 7 + stop 18 + trailing 4
            let total_w = 10.0 + 6.0 + 7.0 + text_w + 7.0 + 18.0 + 4.0;
            let h = 26.0;
            let x =
                (center.x - total_w * 0.5).clamp(screen.x + 8.0, (screen.max_x() - total_w - 8.0).max(screen.x + 8.0));
            let y = (pill_cy - h * 0.5).clamp(screen.y + 8.0, (screen.max_y() - h - 8.0).max(screen.y + 8.0));
            let frame = Rect::new(x, y, total_w, h);
            let dot_center = Point::new(x + 10.0 + 3.0, y + h * 0.5);
            let stop_btn = Rect::new(x + total_w - 4.0 - 18.0, y + (h - 18.0) * 0.5, 18.0, 18.0);
            return Some(PillLayout::Label {
                frame,
                dot_center,
                stop_btn,
            });
        }

        None
    }

    /// Hit-test a global DIP point against a computed [`PillLayout`].
    pub fn hit_test_pill(layout: PillLayout, point: Point) -> Option<PillHit> {
        match layout {
            PillLayout::Confirm {
                frame,
                cancel_btn,
                now_btn,
                ..
            } => {
                if !frame.inset_by(-2.0, -2.0).contains(point) {
                    return None;
                }
                if cancel_btn.contains(point) {
                    Some(PillHit::ConfirmCancel)
                } else if now_btn.contains(point) {
                    Some(PillHit::ConfirmNow)
                } else {
                    Some(PillHit::ConfirmBody)
                }
            }
            PillLayout::Label { frame, stop_btn, .. } => {
                if !frame.inset_by(-2.0, -2.0).contains(point) {
                    return None;
                }
                if stop_btn.contains(point) {
                    Some(PillHit::LabelStop)
                } else {
                    Some(PillHit::LabelBody)
                }
            }
        }
    }
}
