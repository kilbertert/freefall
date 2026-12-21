//! `CommandBox` placement math, System Tray status icon rasterization,
//! and the 1:1 `360px` [`PopoverView`].
//!
//! Matches `app/Sources/FreefallCore/CommandBox.swift`,
//! `app/Sources/FreefallApp/PopoverView.swift`, and
//! `app/Sources/FreefallApp/Shots.swift` 1:1.

use super::canvas::{Canvas, Point, Rect, Size};
use super::theme::{BuddyState, Color, Palette, Radius, Space, ThemeMode, TypeScale};
use super::widgets::{
    HitList, StepGlyphStatus, TextInputState, draw_canopy_switch, draw_card, draw_divider, draw_keycap,
    draw_link_button, draw_primary_button, draw_scrollbar, draw_secondary_button, draw_section_header,
    draw_segmented_control, draw_status_dot, draw_step_glyph, draw_text_input, format_duration, format_elapsed,
    text_input_caret_dip,
};

// ============================================================================
// CommandBox Placement Math (Windows Work-Area & Taskbar Clamping)
// ============================================================================

/// Which edge of a monitor hosts the Windows taskbar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TaskbarEdge {
    Bottom,
    Top,
    Left,
    Right,
}

/// Whether the command box opens anchored to the tray icon or floating top-center.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Presentation {
    Anchored,
    Floating,
}

/// Pure placement geometry for the `360px` Command Box (`CommandBox.swift` 1:1).
///
/// All coordinates use Windows screen space (origin top-left of primary monitor;
/// `y` increases downward; monitors to the left/above may have negative `x`/`y`).
pub struct CommandBox;

impl CommandBox {
    /// Fixed logical width of the Popover Command Box (`PopoverView.swift:62`).
    pub const WIDTH: f32 = 360.0;
    /// Vertical DIPs reserved inside a monitor's visible work area (`CommandBox.swift:56`).
    pub const RESERVE: f32 = 48.0;
    /// Default gap between the box and taskbar/top edge (`CommandBox.swift:85`).
    pub const GAP: f32 = 12.0;
    /// Rounding tolerance for `fits` checks (`CommandBox.swift:68`).
    pub const FITS_TOLERANCE: f32 = 1.0;

    /// Tallest height the command box may reach on a monitor with `work_area`.
    pub fn max_height(work_area: Rect) -> f32 {
        (work_area.h - Self::RESERVE).floor().max(0.0)
    }

    /// True when `frame` lies completely inside `work_area` (within `tolerance`).
    pub fn fits(frame: Rect, work_area: Rect, tolerance: f32) -> bool {
        let expanded = work_area.inset(-tolerance, -tolerance);
        expanded.contains_rect(frame)
    }

    /// Move `frame` the minimum distance to lie fully inside `work_area`.
    /// Shrinks width/height only when `frame` is larger than `work_area`,
    /// preserving the top edge so the Ask field stays reachable at the top.
    pub fn clamped(frame: Rect, work_area: Rect) -> Rect {
        let w = frame.w.min(work_area.w).max(0.0);
        let h = frame.h.min(work_area.h).max(0.0);
        let max_x = (work_area.max_x() - w).max(work_area.x);
        let max_y = (work_area.max_y() - h).max(work_area.y);
        let x = frame.x.clamp(work_area.x, max_x);
        let y = frame.y.clamp(work_area.y, max_y);
        Rect::new(x, y, w, h)
    }

    /// Origin (top-left) for the floating Command Box: horizontally centered
    /// and `gap` DIPs below the top of `work_area`, clamped inside `work_area`.
    pub fn floating_origin(size: Size, work_area: Rect, gap: f32) -> Point {
        let want = Rect::new(
            (work_area.mid_x() - size.w * 0.5).round(),
            (work_area.y + gap).round(),
            size.w,
            size.h,
        );
        Self::clamped(want, work_area).origin()
    }

    /// Infer which edge of `monitor_bounds` holds the Windows taskbar from the
    /// difference between full monitor bounds (`rcMonitor`) and work area (`rcWork`).
    pub fn detect_taskbar_edge(monitor_bounds: Rect, work_area: Rect) -> TaskbarEdge {
        let bottom_inset = monitor_bounds.max_y() - work_area.max_y();
        let top_inset = work_area.y - monitor_bounds.y;
        let left_inset = work_area.x - monitor_bounds.x;
        let right_inset = monitor_bounds.max_x() - work_area.max_x();

        let best = bottom_inset.max(top_inset).max(left_inset).max(right_inset);
        if best <= 0.5 {
            return TaskbarEdge::Bottom;
        }
        if (bottom_inset - best).abs() <= 0.5 {
            TaskbarEdge::Bottom
        } else if (top_inset - best).abs() <= 0.5 {
            TaskbarEdge::Top
        } else if (left_inset - best).abs() <= 0.5 {
            TaskbarEdge::Left
        } else {
            TaskbarEdge::Right
        }
    }

    /// Choose anchored vs floating presentation based on whether the tray icon
    /// rect is visible, non-empty, and on its monitor (`CommandBox.swift:17`).
    pub fn choose_presentation(tray_icon: Option<Rect>, visible: bool, monitor_bounds: Option<Rect>) -> Presentation {
        let (Some(icon), Some(mon)) = (tray_icon, monitor_bounds) else {
            return Presentation::Floating;
        };
        if !visible || icon.is_empty() || !mon.contains_point(Point::new(icon.mid_x(), icon.mid_y())) {
            return Presentation::Floating;
        }
        Presentation::Anchored
    }

    /// Compute the exact clamped screen rect for a Command Box of `size`
    /// anchored to `tray_icon` on a monitor with `monitor_bounds` and `work_area`.
    /// Works cleanly above a bottom taskbar, below a top taskbar, or beside a
    /// left/right taskbar on any primary or secondary monitor.
    pub fn anchored_frame(
        size: Size,
        tray_icon: Option<Rect>,
        monitor_bounds: Rect,
        work_area: Rect,
        gap: f32,
    ) -> Rect {
        let Some(icon) =
            tray_icon.filter(|r| !r.is_empty() && monitor_bounds.contains_point(Point::new(r.mid_x(), r.mid_y())))
        else {
            let origin = Self::floating_origin(size, work_area, gap);
            return Self::clamped(Rect::new(origin.x, origin.y, size.w, size.h), work_area);
        };

        let edge = Self::detect_taskbar_edge(monitor_bounds, work_area);
        let desired = match edge {
            TaskbarEdge::Bottom => Rect::new(
                (icon.mid_x() - size.w * 0.5).round(),
                (work_area.max_y() - gap - size.h).round(),
                size.w,
                size.h,
            ),
            TaskbarEdge::Top => Rect::new(
                (icon.mid_x() - size.w * 0.5).round(),
                (work_area.y + gap).round(),
                size.w,
                size.h,
            ),
            TaskbarEdge::Left => Rect::new(
                (work_area.x + gap).round(),
                (icon.mid_y() - size.h * 0.5).round(),
                size.w,
                size.h,
            ),
            TaskbarEdge::Right => Rect::new(
                (work_area.max_x() - gap - size.w).round(),
                (icon.mid_y() - size.h * 0.5).round(),
                size.w,
                size.h,
            ),
        };
        Self::clamped(desired, work_area)
    }

    /// Return the work area of the monitor containing `pointer` (inclusive of
    /// edges), falling back to the primary monitor (first entry).
    pub fn work_area_at(pointer: Point, monitors: &[(Rect, Rect)]) -> Option<Rect> {
        monitors
            .iter()
            .find(|(bounds, _)| bounds.contains_point(pointer))
            .or_else(|| monitors.first())
            .map(|(_, work)| *work)
    }

    /// Plain-words explanation when the Open Command Box shortcut cannot work
    /// (`CommandBox.swift:36-45`).
    pub fn open_shortcut_problem(
        open: Option<&str>,
        talk: &str,
        stop: Option<&str>,
        system_held: bool,
        registered: bool,
    ) -> Option<String> {
        let open = open?;
        let fix = "Pick another in Settings > Shortcuts > Open the command box.";
        if open.eq_ignore_ascii_case(talk) {
            return Some(format!(
                "{open} is your talk shortcut, so it cannot also open the command box. {fix}"
            ));
        }
        if let Some(stop) = stop
            && open.eq_ignore_ascii_case(stop)
        {
            return Some(format!(
                "{open} is your stop shortcut, so it cannot also open the command box. {fix}"
            ));
        }
        if system_held {
            return Some(format!("{open} switches the keyboard input source on this PC. {fix}"));
        }
        if !registered {
            return Some(format!("{open} is already used by another app. {fix}"));
        }
        None
    }
}

// ============================================================================
// Tray Status & OS-Neutral Tray Icon Rasterizer
// ============================================================================

/// Visual status for the Windows System Tray icon (`win/tray.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TrayStatus {
    #[default]
    Disconnected,
    Ready,
    Listening,
    Thinking,
    Working,
    Paused,
    Error,
}

impl TrayStatus {
    pub const ALL: [TrayStatus; 7] = [
        TrayStatus::Disconnected,
        TrayStatus::Ready,
        TrayStatus::Listening,
        TrayStatus::Thinking,
        TrayStatus::Working,
        TrayStatus::Paused,
        TrayStatus::Error,
    ];

    pub fn from_popover(state: &PopoverState) -> Self {
        match &state.status {
            ConnectionStatus::Off | ConnectionStatus::Connecting => Self::Disconnected,
            ConnectionStatus::Unreachable(_) => Self::Error,
            ConnectionStatus::Connected => match state.menu_bar_activity().display_label() {
                BuddyState::Idle | BuddyState::Done => Self::Ready,
                BuddyState::Listening => Self::Listening,
                BuddyState::Thinking => Self::Thinking,
                BuddyState::Working => Self::Working,
                BuddyState::Waiting | BuddyState::Paused => Self::Paused,
                BuddyState::Error => Self::Error,
            },
        }
    }

    pub fn badge_color(self, palette: &Palette) -> Option<Color> {
        match self {
            Self::Disconnected | Self::Ready => None,
            Self::Listening | Self::Thinking | Self::Working => Some(palette.canopy),
            Self::Paused => Some(palette.hold),
            Self::Error => Some(palette.cutaway),
        }
    }
}

/// Render a square RGBA8 Canopy tray icon for `status` (`size_px`, e.g. 16, 24, 32).
pub fn render_tray_icon_canvas(status: TrayStatus, dark_taskbar: bool, size_px: u32) -> Canvas {
    let size = size_px.max(16) as f32;
    let mut canvas = Canvas::new(size, size, 1.0);
    let palette = Palette::for_mode(if dark_taskbar {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    });
    let stroke = match (status, dark_taskbar) {
        (TrayStatus::Disconnected, true) => Color::WHITE.with_alpha(0.55),
        (TrayStatus::Disconnected, false) => Color::from_hex_alpha(0x15171C, 0.50),
        (_, true) => Color::WHITE,
        (_, false) => Color::from_hex(0x15171C),
    };
    canvas.draw_tray_drop_icon(stroke, status.badge_color(&palette));
    canvas
}

// ============================================================================
// Popover Domain Models (1:1 with PopoverView.swift & AppState.swift)
// ============================================================================

/// Brain WebSocket connection state (`AppState.swift:110`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ConnectionStatus {
    #[default]
    Off,
    Connecting,
    Connected,
    Unreachable(String),
}

/// 4-way execution mode (`Components.swift:67-84`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum InputMode {
    DryRun,
    #[default]
    Background,
    Drive,
    Guide,
}

impl InputMode {
    pub const ALL: [InputMode; 4] = [
        InputMode::DryRun,
        InputMode::Background,
        InputMode::Drive,
        InputMode::Guide,
    ];

    pub const fn title(self) -> &'static str {
        match self {
            Self::DryRun => "Dry-run",
            Self::Background => "Background",
            Self::Drive => "Drive",
            Self::Guide => "Guide",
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

    pub const fn index(self) -> usize {
        match self {
            Self::DryRun => 0,
            Self::Background => 1,
            Self::Drive => 2,
            Self::Guide => 3,
        }
    }

    pub const fn from_index(idx: usize) -> Option<Self> {
        match idx {
            0 => Some(Self::DryRun),
            1 => Some(Self::Background),
            2 => Some(Self::Drive),
            3 => Some(Self::Guide),
            _ => None,
        }
    }
}

/// Normalizes brain resting `"Listening"` to `"Idle"` when mic is closed (`AppState.swift:113`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MenuBarActivity {
    pub label: BuddyState,
    pub microphone_open: bool,
}

impl MenuBarActivity {
    pub const fn display_label(self) -> BuddyState {
        match self.label {
            BuddyState::Idle | BuddyState::Listening => {
                if self.microphone_open {
                    BuddyState::Listening
                } else {
                    BuddyState::Idle
                }
            }
            other => other,
        }
    }

    pub const fn is_active(self) -> bool {
        self.microphone_open
            || matches!(
                self.label,
                BuddyState::Thinking | BuddyState::Working | BuddyState::Waiting
            )
    }
}

/// One-click model recommendation card shown for Demo or unkeyed providers (`ModelChoice.Offer`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelOffer {
    pub provider: Option<String>,
    pub title: String,
    pub note: String,
}

/// Single step in the active task timeline (`PopoverView.swift:323`).
#[derive(Debug, Clone, PartialEq)]
pub struct StepSummary {
    pub id: String,
    pub text: String,
    pub status: StepGlyphStatus,
    pub total_ms: f64,
}

/// Task summary for the `Now` active card or `Recent` list.
#[derive(Debug, Clone, PartialEq)]
pub struct TaskSummary {
    pub id: String,
    pub title: String,
    pub landed: bool,
    pub duration_s: f64,
    pub age_label: String,
    pub steps: Vec<StepSummary>,
}

/// Complete view-model rendered by [`PopoverView`].
#[derive(Debug, Clone)]
pub struct PopoverState {
    pub status: ConnectionStatus,
    pub label: BuddyState,
    pub microphone_open: bool,
    pub brain_note: Option<String>,
    pub sending_text: String,
    pub model_offer: Option<ModelOffer>,
    pub ask_input: TextInputState,
    pub ask_focused: bool,
    pub listening: bool,
    pub talk_shortcut_display: String,
    pub talk_moved_note: Option<String>,
    pub shortcut_note: Option<String>,
    pub update_note: Option<String>,
    pub live: bool,
    pub live_detail: Option<String>,
    pub live_disabled_reason: Option<String>,
    pub mode: InputMode,
    pub drive_consent: bool,
    pub is_demo_model: bool,
    pub answer: Option<String>,
    pub answer_is_problem: bool,
    pub answer_note: Option<String>,
    pub current: Option<TaskSummary>,
    pub countdown_s: u32,
    pub recent: Vec<TaskSummary>,
    /// Maximum height of the command box (`CommandBox::max_height`); `None` for natural height / shots.
    pub maximum_height: Option<f32>,
    /// Vertical scroll offset inside the `activity` region (DIPs).
    pub scroll_offset: f32,
    /// Currently hovered interactive action (for hover-diff repaint suppression).
    pub hovered_action: Option<PopoverAction>,
    /// Last pointer position in logical DIPs (used when rendering hover state).
    pub hover_pos: Option<Point>,
}

impl Default for PopoverState {
    fn default() -> Self {
        Self {
            status: ConnectionStatus::Off,
            label: BuddyState::Idle,
            microphone_open: false,
            brain_note: None,
            sending_text: "Your screen, voice and app text stay on this PC".to_string(),
            model_offer: None,
            ask_input: TextInputState::new(),
            ask_focused: false,
            listening: false,
            talk_shortcut_display: "Ctrl+Space".to_string(),
            talk_moved_note: None,
            shortcut_note: None,
            update_note: None,
            live: false,
            live_detail: None,
            live_disabled_reason: None,
            mode: InputMode::Background,
            drive_consent: false,
            is_demo_model: false,
            answer: None,
            answer_is_problem: false,
            answer_note: None,
            current: None,
            countdown_s: 3,
            recent: Vec::new(),
            maximum_height: None,
            scroll_offset: 0.0,
            hovered_action: None,
            hover_pos: None,
        }
    }
}

impl PopoverState {
    pub fn menu_bar_activity(&self) -> MenuBarActivity {
        MenuBarActivity {
            label: self.label,
            microphone_open: self.microphone_open || self.listening,
        }
    }

    /// Header status word and dot color (`PopoverView.swift:83-92`).
    pub fn status_badge(&self, p: &Palette) -> (&'static str, Color) {
        match &self.status {
            ConnectionStatus::Off => ("Not connected", p.ink3),
            ConnectionStatus::Connecting => ("Connecting", p.hold),
            ConnectionStatus::Unreachable(_) => ("Not reachable", p.cutaway),
            ConnectionStatus::Connected => {
                let s = self.menu_bar_activity().display_label();
                if s == BuddyState::Idle {
                    ("Ready", p.landed)
                } else {
                    (s.word(), s.dot(p))
                }
            }
        }
    }

    /// Mode explanation note beneath the segmented switch (`PopoverView.swift:253`).
    pub fn mode_note(&self) -> &'static str {
        if self.is_demo_model && self.mode != InputMode::Guide {
            "The Demo model always runs as a dry run (or Guide): it plans and clicks nothing."
        } else {
            self.mode.note()
        }
    }

    /// Attempt to select a mode; refuses `Drive` unless `drive_consent` is enabled.
    pub fn select_mode(&mut self, mode: InputMode) -> bool {
        if mode == InputMode::Drive && !self.drive_consent {
            return false;
        }
        self.mode = mode;
        true
    }

    /// Clamp scroll offset to `[0, max_scroll]`.
    pub fn scroll_by(&mut self, delta_y: f32, layout: &PopoverLayout) {
        let max_scroll = (layout.activity_content_height - layout.activity_viewport.h).max(0.0);
        self.scroll_offset = (self.scroll_offset + delta_y).clamp(0.0, max_scroll);
    }

    /// Updates hovered control state from mouse position `pos` against `layout`.
    /// Returns `true` ONLY when the hovered [`PopoverAction`] changes, eliminating
    /// redundant mouse-move repaints while moving inside the same control or blank space.
    pub fn update_hover(&mut self, pos: impl Into<Option<Point>>, layout: &PopoverLayout) -> bool {
        let pos = pos.into();
        let next = pos.and_then(|pt| match layout.hit_test(pt) {
            Some(PopoverAction::FocusAskAt(_)) => Some(PopoverAction::FocusAsk),
            other => other,
        });
        self.hover_pos = pos;
        if next != self.hovered_action {
            self.hovered_action = next;
            true
        } else {
            false
        }
    }

    /// Returns the answer text ready to insert into the focused app (`None` when no answer
    /// is shown or when the card is showing a problem report).
    pub fn answer_to_insert(&self) -> Option<&str> {
        if self.answer_is_problem {
            return None;
        }
        self.answer.as_deref().filter(|s| !s.trim().is_empty())
    }

    /// Apply local UI state mutations for `action`; callers can also inspect
    /// the action to dispatch side effects (network, settings window, quit, etc.).
    pub fn apply_local(&mut self, action: &PopoverAction) {
        match action {
            PopoverAction::ToggleMic => {
                self.listening = !self.listening;
                self.microphone_open = self.listening;
            }
            PopoverAction::FocusAsk => {
                self.ask_focused = true;
            }
            PopoverAction::FocusAskAt(local_x) => {
                self.ask_focused = true;
                self.ask_input.set_cursor_from_click_x(*local_x, TypeScale::BODY);
            }
            PopoverAction::DismissShortcutNotice => {
                self.talk_moved_note = None;
            }
            PopoverAction::DismissUpdate => {
                self.update_note = None;
            }
            PopoverAction::ToggleLive => {
                if self.live_disabled_reason.is_none() {
                    self.live = !self.live;
                }
            }
            PopoverAction::SelectMode(m) => {
                let _ = self.select_mode(*m);
            }
            PopoverAction::RequestDriveConsent => {
                self.answer_note = Some("Enable Drive in Settings > Safety".to_string());
            }
            PopoverAction::DismissAnswer => {
                self.answer = None;
                self.answer_note = None;
                self.answer_is_problem = false;
            }
            PopoverAction::CopyAnswer | PopoverAction::CopyReport => {
                if self.answer.is_some() {
                    self.answer_note = Some("Copied".to_string());
                }
            }
            PopoverAction::InsertAnswer => {
                if self.answer_to_insert().is_some() {
                    self.answer_note = Some("Inserted".to_string());
                }
            }
            PopoverAction::SubmitAsk(_) => {
                self.ask_input.clear();
            }
            _ => {}
        }
    }
}

/// Every interactive action emitted by [`PopoverView`].
#[derive(Debug, Clone, PartialEq)]
pub enum PopoverAction {
    OpenSettings,
    OpenHistory,
    RetryBrain,
    AcceptModelOffer,
    OpenOtherModels,
    ToggleMic,
    FocusAsk,
    FocusAskAt(f32),
    SubmitAsk(String),
    DismissShortcutNotice,
    ChangeShortcut,
    DownloadUpdate,
    DismissUpdate,
    ToggleLive,
    SelectMode(InputMode),
    RequestDriveConsent,
    DismissAnswer,
    CopyAnswer,
    InsertAnswer,
    CopyReport,
    StopTask,
    SelectRecentTask(String),
    Quit,
}

/// Measured layout and hit-test map for a rendered [`PopoverView`].
#[derive(Debug, Clone)]
pub struct PopoverLayout {
    pub width: f32,
    pub height: f32,
    pub natural_height: f32,
    pub ask_rect: Rect,
    pub activity_viewport: Rect,
    pub activity_content_height: f32,
    pub hits: HitList<PopoverAction>,
}

impl PopoverLayout {
    pub fn hit_test(&self, pt: Point) -> Option<PopoverAction> {
        match self.hits.hit_test(pt) {
            Some(PopoverAction::FocusAsk) => Some(PopoverAction::FocusAskAt((pt.x - self.ask_rect.x).max(0.0))),
            other => other,
        }
    }

    /// Logical DIP caret rectangle `(caret_x, top_y, height)` for the Ask field,
    /// used to anchor the native Windows IME candidate window beneath the caret.
    pub fn ask_caret_dip(&self, state: &PopoverState) -> (f32, f32, f32) {
        text_input_caret_dip(self.ask_rect, &state.ask_input)
    }
}

// ============================================================================
// PopoverView Renderer (360px 1:1 Layout)
// ============================================================================

/// 1:1 `360px` Popover Command Box renderer.
pub struct PopoverView;

impl PopoverView {
    const PAD: f32 = Space::POPOVER_PADDING;
    const CONTENT_W: f32 = CommandBox::WIDTH - 2.0 * Space::POPOVER_PADDING;
    const FOOTER_H: f32 = 34.0;

    /// Render `PopoverView` at `scale` into an anti-aliased RGBA8 [`Canvas`],
    /// returning both the bitmap and its exact interactive [`PopoverLayout`].
    pub fn render(state: &PopoverState, theme: ThemeMode, scale: f32, hover: Option<Point>) -> (Canvas, PopoverLayout) {
        let hover = hover.or_else(|| state.hovered_action.as_ref().and(state.hover_pos));
        let p = Palette::for_mode(theme);
        let top_h = Self::measure_top_height(state);
        let act_h = Self::measure_activity_height(state);
        let natural_height = (top_h + act_h + 1.0 + Self::FOOTER_H).ceil();

        let (height, viewport_h) = match state.maximum_height {
            Some(max_h) if max_h > 0.0 && natural_height > max_h => {
                let avail = (max_h - top_h - 1.0 - Self::FOOTER_H).max(0.0);
                (max_h.ceil(), avail)
            }
            _ => (natural_height, act_h),
        };

        let mut canvas = Canvas::new(CommandBox::WIDTH, height, scale);
        let mut hits = HitList::new();

        // Popover container surface.
        let bounds = Rect::new(0.0, 0.0, CommandBox::WIDTH, height);
        canvas.fill_rounded_rect(bounds, Radius::POPOVER, p.surface);
        canvas.stroke_rounded_rect(bounds, Radius::POPOVER, 0.5, p.hairline);

        let x = Self::PAD;
        let w = Self::CONTENT_W;
        let mut y = 12.0;

        // 1. Header: DropMark(16) + "Freefall" + status dot & word + gear button
        {
            let row_h = 24.0;
            canvas.draw_drop_mark(x, y + 4.0, 16.0, &p, BuddyState::Idle);
            canvas.draw_text_vcenter(x + 24.0, y, row_h, "Freefall", TypeScale::HEADLINE, p.ink);

            let gear_rect = Rect::new(x + w - 24.0, y, 24.0, 24.0);
            if hover.is_some_and(|pt| gear_rect.contains_point(pt)) {
                canvas.fill_rounded_rect(gear_rect, 6.0, p.ink.with_alpha(0.06));
            }
            canvas.draw_icon_gear(gear_rect.mid_x(), gear_rect.mid_y(), 13.0, p.ink2);
            hits.push(gear_rect, PopoverAction::OpenSettings);

            let (word, dot_col) = state.status_badge(&p);
            let word_w = Canvas::measure_text(word, TypeScale::CAPTION);
            let status_right = gear_rect.x - 8.0;
            canvas.draw_text_right(status_right, y, row_h, word, TypeScale::CAPTION, p.ink2);
            draw_status_dot(&mut canvas, status_right - word_w - 8.0, y + row_h * 0.5, dot_col);
            y += row_h + 10.0;
        }

        // 2. Brain problem banner (when disconnected / unreachable and note present)
        if let Some(note) = &state.brain_note
            && state.status != ConnectionStatus::Connected
        {
            let failed = matches!(state.status, ConnectionStatus::Unreachable(_));
            let retry_w = if failed {
                Canvas::measure_text("Retry", TypeScale::CALLOUT) + 8.0
            } else {
                0.0
            };
            let text_w = (w - 18.0 - retry_w - if failed { 6.0 } else { 0.0 }).max(40.0);
            if failed {
                canvas.draw_icon_warning(x + 6.0, y + 8.0, 11.5, p.cutaway, p.surface);
            } else {
                canvas.stroke_circle(x + 6.0, y + 8.0, 4.5, 1.4, p.hold);
            }
            let h = canvas
                .draw_wrapped_text(Point::new(x + 18.0, y), text_w, 4, note, TypeScale::CALLOUT, p.ink2)
                .max(16.0);
            if failed {
                let rr = Rect::new(x + w - retry_w, y - 1.0, retry_w, 18.0);
                let hov = hover.is_some_and(|pt| rr.contains_point(pt));
                draw_link_button(&mut canvas, rr, "Retry", p.ink2, hov, false);
                hits.push(rr, PopoverAction::RetryBrain);
            }
            y += h + 10.0;
        }

        // 3. Live `sending` disclosure row when connected
        if state.status == ConnectionStatus::Connected {
            draw_status_dot(&mut canvas, x + 3.0, y + 8.0, p.canopy);
            let h = canvas
                .draw_wrapped_text(
                    Point::new(x + 12.0, y),
                    w - 12.0,
                    2,
                    &state.sending_text,
                    TypeScale::CALLOUT,
                    p.ink2,
                )
                .max(16.0);
            y += h + 10.0;
        }

        // 4. Optional ModelOffer one-click card
        if let Some(offer) = &state.model_offer {
            let note_lines = Canvas::wrap_text(&offer.note, TypeScale::CALLOUT, w - 20.0 - 18.0, 5);
            let note_h = (note_lines.len() as f32 * TypeScale::CALLOUT.line_height()).max(16.0);
            let card_h = 10.0 + note_h + 8.0 + 28.0 + 10.0;
            let card_rect = Rect::new(x, y, w, card_h);
            draw_card(
                &mut canvas,
                card_rect,
                Radius::CARD,
                p.surface_sunken,
                Some((p.hold.with_alpha(0.60), 1.0)),
            );

            canvas.draw_icon_warning(x + 16.0, y + 17.5, 11.5, p.hold, p.surface_sunken);
            let _ = canvas.draw_wrapped_text(
                Point::new(x + 28.0, y + 10.0),
                w - 38.0,
                5,
                &offer.note,
                TypeScale::CALLOUT,
                p.ink,
            );

            let btn_y = y + 10.0 + note_h + 8.0;
            let primary_w = (Canvas::measure_text(&offer.title, TypeScale::BUTTON) + 24.0).min(w - 20.0);
            let primary_rect = Rect::new(x + 10.0, btn_y, primary_w, 28.0);
            let hov = hover.is_some_and(|pt| primary_rect.contains_point(pt));
            draw_primary_button(&mut canvas, primary_rect, &offer.title, &p, true, hov, false);
            hits.push(primary_rect, PopoverAction::AcceptModelOffer);

            if offer.provider.is_some() {
                let other_w = Canvas::measure_text("Other models", TypeScale::CALLOUT) + 10.0;
                let other_rect = Rect::new(primary_rect.max_x() + 10.0, btn_y, other_w, 28.0);
                let ohov = hover.is_some_and(|pt| other_rect.contains_point(pt));
                draw_link_button(&mut canvas, other_rect, "Other models", p.ink2, ohov, false);
                hits.push(other_rect, PopoverAction::OpenOtherModels);
            }
            y += card_h + 10.0;
        }

        // 5. Ask field (height 40, leading 28×28 mic button + text input)
        let ask_rect = {
            let field_rect = Rect::new(x, y, w, 40.0);
            let leading_inset = 42.0;
            draw_text_input(
                &mut canvas,
                field_rect,
                &state.ask_input,
                "Ask Freefall to do something",
                state.ask_focused,
                leading_inset,
                &p,
            );
            hits.push(Rect::new(x + 40.0, y, w - 40.0, 40.0), PopoverAction::FocusAsk);

            let mic_rect = Rect::new(x + 6.0, y + 6.0, 28.0, 28.0);
            let mcx = mic_rect.mid_x();
            let mcy = mic_rect.mid_y();
            if state.listening {
                canvas.fill_circle(mcx, mcy, 14.0, p.canopy);
                canvas.draw_icon_mic(mcx, mcy, 12.5, Color::WHITE);
            } else {
                canvas.stroke_circle(mcx, mcy, 13.4, 1.2, p.canopy);
                canvas.draw_icon_mic(mcx, mcy, 12.5, p.canopy);
            }
            hits.push(mic_rect, PopoverAction::ToggleMic);
            let text_rect = Rect::new(x + leading_inset, y, w - leading_inset, 40.0);
            y += 40.0 + 6.0;
            text_rect
        };

        // 6. Talk shortcut hint row (`Hold [Ctrl+Space] to talk from any app` + `Instant: “scroll down”`)
        {
            let row_h = 20.0;
            let mut hx = x;
            canvas.draw_text_vcenter(hx, y, row_h, "Hold", TypeScale::CAPTION, p.ink2);
            hx += Canvas::measure_text("Hold", TypeScale::CAPTION) + 4.0;
            let cap = draw_keycap(&mut canvas, hx, y, &state.talk_shortcut_display, state.listening, &p);
            hx = cap.max_x() + 4.0;

            let instant = "Instant: “scroll down”";
            let instant_w = Canvas::measure_text(instant, TypeScale::CAPTION);
            let talk_tail = "to talk from any app";
            let talk_short = "to talk";
            let talk_tail_w = Canvas::measure_text(talk_tail, TypeScale::CAPTION);
            let talk_short_w = Canvas::measure_text(talk_short, TypeScale::CAPTION);
            let rem = (x + w) - hx;
            if talk_tail_w + 4.0 + instant_w <= rem {
                canvas.draw_text_vcenter(hx, y, row_h, talk_tail, TypeScale::CAPTION, p.ink2);
                canvas.draw_text_right(x + w, y, row_h, instant, TypeScale::CAPTION, p.ink3);
            } else if talk_short_w + 6.0 + instant_w <= rem {
                // Wider Windows shortcuts (e.g. Ctrl+Shift+Space): keep both phrases legible and untruncated.
                canvas.draw_text_vcenter(hx, y, row_h, talk_short, TypeScale::CAPTION, p.ink2);
                canvas.draw_text_right(x + w, y, row_h, instant, TypeScale::CAPTION, p.ink3);
            } else {
                let avail_left = (rem - 6.0 - instant_w.min(rem * 0.45)).max(36.0);
                let left_txt = Canvas::truncate_tail(talk_short, TypeScale::CAPTION, avail_left);
                canvas.draw_text_vcenter(hx, y, row_h, &left_txt, TypeScale::CAPTION, p.ink2);
                let avail_right =
                    ((x + w) - (hx + Canvas::measure_text(&left_txt, TypeScale::CAPTION) + 6.0)).max(24.0);
                let right_txt = Canvas::truncate_tail(instant, TypeScale::CAPTION, avail_right);
                canvas.draw_text_right(x + w, y, row_h, &right_txt, TypeScale::CAPTION, p.ink3);
            }
            y += row_h;
        }

        // 7. Optional dismissable shortcut-moved or clash notice
        if let Some((note, dismissable)) = state
            .talk_moved_note
            .as_deref()
            .map(|n| (n, true))
            .or_else(|| state.shortcut_note.as_deref().map(|n| (n, false)))
        {
            y += 6.0;
            let btn_label = if dismissable { "OK" } else { "Change" };
            let btn_w = Canvas::measure_text(btn_label, TypeScale::CALLOUT) + 6.0;
            let text_w = (w - 18.0 - btn_w - 6.0).max(40.0);
            canvas.draw_icon_keyboard(x + 6.5, y + 6.0, 11.0, p.hold);
            let nh = canvas
                .draw_wrapped_text(Point::new(x + 18.0, y), text_w, 3, note, TypeScale::CAPTION, p.ink2)
                .max(15.0);
            let br = Rect::new(x + w - btn_w, y - 2.0, btn_w, 16.0);
            let hov = hover.is_some_and(|pt| br.contains_point(pt));
            draw_link_button(&mut canvas, br, btn_label, p.ink2, hov, false);
            hits.push(
                br,
                if dismissable {
                    PopoverAction::DismissShortcutNotice
                } else {
                    PopoverAction::ChangeShortcut
                },
            );
            y += nh;
        }

        // 8. Optional update banner
        if let Some(note) = &state.update_note {
            y += 6.0;
            let later_w = Canvas::measure_text("Later", TypeScale::CALLOUT) + 6.0;
            let dl_w = Canvas::measure_text("Download…", TypeScale::CALLOUT) + 6.0;
            let text_w = (w - 18.0 - dl_w - later_w - 10.0).max(40.0);
            canvas.draw_icon_download(x + 6.0, y + 6.0, 11.0, p.sky);
            let nh = canvas
                .draw_wrapped_text(Point::new(x + 18.0, y), text_w, 3, note, TypeScale::CAPTION, p.ink2)
                .max(15.0);
            let later_rect = Rect::new(x + w - later_w, y - 2.0, later_w, 16.0);
            let dl_rect = Rect::new(later_rect.x - 4.0 - dl_w, y - 2.0, dl_w, 16.0);
            draw_link_button(
                &mut canvas,
                dl_rect,
                "Download…",
                p.ink2,
                hover.is_some_and(|pt| dl_rect.contains_point(pt)),
                false,
            );
            draw_link_button(
                &mut canvas,
                later_rect,
                "Later",
                p.ink2,
                hover.is_some_and(|pt| later_rect.contains_point(pt)),
                false,
            );
            hits.push(dl_rect, PopoverAction::DownloadUpdate);
            hits.push(later_rect, PopoverAction::DismissUpdate);
            y += nh;
        }

        // 9. Mode section: Live toggle + 4-mode segmented switch + mode description
        y += 10.0;
        {
            // Live toggle row (height 30)
            let row_h = 30.0;
            let live_dot = if state.live { p.canopy } else { p.ink3 };
            draw_status_dot(&mut canvas, x + 3.0, y + row_h * 0.5, live_dot);
            canvas.draw_text(x + 14.0, y + 1.0, "Live", TypeScale::LABEL, p.ink);
            let sub = if let Some(reason) = &state.live_disabled_reason {
                reason.as_str()
            } else if state.live {
                state.live_detail.as_deref().unwrap_or("Listening and watching")
            } else {
                "Talk while it watches and acts"
            };
            let sub_clipped = Canvas::truncate_tail(sub, TypeScale::CAPTION, w - 14.0 - 40.0);
            canvas.draw_text(x + 14.0, y + 16.0, &sub_clipped, TypeScale::CAPTION, p.ink2);
            let sw_rect = draw_canopy_switch(
                &mut canvas,
                x + w - 32.0,
                y + (row_h - 19.0) * 0.5,
                state.live,
                state.live_disabled_reason.is_some(),
                &p,
            );
            if state.live_disabled_reason.is_none() {
                hits.push(sw_rect, PopoverAction::ToggleLive);
            }
            y += row_h + 10.0;

            // 4-mode segmented switch (`Dry-run | Background | Drive | Guide`)
            let seg_rect = Rect::new(x, y, w, 28.0);
            let seg_items = [
                (InputMode::DryRun.title(), true),
                (InputMode::Background.title(), true),
                (InputMode::Drive.title(), state.drive_consent),
                (InputMode::Guide.title(), true),
            ];
            let seg_rects = draw_segmented_control(&mut canvas, seg_rect, &seg_items, state.mode.index(), &p);
            for (i, sr) in seg_rects.into_iter().enumerate() {
                if let Some(m) = InputMode::from_index(i) {
                    if m == InputMode::Drive && !state.drive_consent {
                        hits.push(sr, PopoverAction::RequestDriveConsent);
                    } else {
                        hits.push(sr, PopoverAction::SelectMode(m));
                    }
                }
            }
            y += 28.0 + 7.0;

            // Mode explanation note
            let nh = canvas.draw_wrapped_text(Point::new(x, y), w, 3, state.mode_note(), TypeScale::CALLOUT, p.ink2);
            y += nh + 12.0;
        }

        // 10. Scrollable Activity viewport (Answer + Now + Recent)
        let activity_viewport = Rect::new(0.0, y, CommandBox::WIDTH, viewport_h);
        let max_scroll = (act_h - viewport_h).max(0.0);
        let scroll = state.scroll_offset.clamp(0.0, max_scroll);
        canvas.push_clip(activity_viewport);

        let mut ay = y - scroll;
        let push_clipped_hit = |hits: &mut HitList<PopoverAction>, rect: Rect, action: PopoverAction| {
            let clipped = rect.intersect(activity_viewport);
            if !clipped.is_empty() {
                hits.push(clipped, action);
            }
        };

        // 10a. Answer / What happened card
        if let Some(ans) = &state.answer {
            draw_divider(&mut canvas, 0.0, ay, CommandBox::WIDTH, &p);
            ay += 1.0 + Self::PAD;

            let text_h = Self::measure_wrapped_height(ans, TypeScale::BODY, w - 20.0, 6);
            let card_h = 10.0 + 16.0 + 8.0 + text_h + 8.0 + 28.0 + 10.0;
            let card_rect = Rect::new(x, ay, w, card_h);
            draw_card(&mut canvas, card_rect, Radius::CARD, p.surface_sunken, None);

            let hdr = Rect::new(x + 10.0, ay + 10.0, w - 20.0, 16.0);
            let title = if state.answer_is_problem {
                "What happened"
            } else {
                "Answer"
            };
            if let Some(dismiss_rect) = draw_section_header(&mut canvas, hdr, title, Some("Dismiss"), &p) {
                push_clipped_hit(&mut hits, dismiss_rect, PopoverAction::DismissAnswer);
            }

            let _ = canvas.draw_wrapped_text(
                Point::new(x + 10.0, ay + 34.0),
                w - 20.0,
                6,
                ans,
                TypeScale::BODY,
                p.ink,
            );

            let btn_y = ay + 34.0 + text_h + 8.0;
            let copy_w = (Canvas::measure_text("Copy", TypeScale::BUTTON_SECONDARY) + 24.0).max(58.0);
            let copy_rect = Rect::new(x + 10.0, btn_y, copy_w, 28.0);
            draw_secondary_button(
                &mut canvas,
                copy_rect,
                "Copy",
                &p,
                hover.is_some_and(|pt| copy_rect.contains_point(pt)),
                false,
            );
            push_clipped_hit(&mut hits, copy_rect, PopoverAction::CopyAnswer);

            let second_label = if state.answer_is_problem {
                "Copy a report"
            } else {
                "Insert"
            };
            let second_action = if state.answer_is_problem {
                PopoverAction::CopyReport
            } else {
                PopoverAction::InsertAnswer
            };
            let second_w = (Canvas::measure_text(second_label, TypeScale::BUTTON_SECONDARY) + 24.0).max(66.0);
            let second_rect = Rect::new(copy_rect.max_x() + 8.0, btn_y, second_w, 28.0);
            draw_secondary_button(
                &mut canvas,
                second_rect,
                second_label,
                &p,
                hover.is_some_and(|pt| second_rect.contains_point(pt)),
                false,
            );
            push_clipped_hit(&mut hits, second_rect, second_action);

            if let Some(note) = &state.answer_note {
                canvas.draw_text_right(x + w - 10.0, btn_y, 28.0, note, TypeScale::CAPTION, p.ink2);
            }

            ay += card_h + Self::PAD;
        }

        // 10b. Active task (`Now`) card with vertical timeline & Stop pill
        if let Some(task) = &state.current {
            draw_divider(&mut canvas, 0.0, ay, CommandBox::WIDTH, &p);
            ay += 1.0 + Self::PAD;

            let hdr = Rect::new(x, ay, w, 16.0);
            let _ = draw_section_header(&mut canvas, hdr, "Now", None, &p);
            ay += 16.0 + 8.0;

            let steps_h = (task.steps.len() as f32) * 24.0;
            let card_h = 10.0 + 22.0 + 8.0 + steps_h + 10.0;
            let card_rect = Rect::new(x, ay, w, card_h);
            draw_card(&mut canvas, card_rect, Radius::CARD, p.surface_sunken, None);

            // Top header inside Now card: title + elapsed + Stop pill button
            let top_y = ay + 10.0;
            let stop_w = (Canvas::measure_text("Stop", TypeScale::LABEL) + 25.0).max(52.0);
            let stop_rect = Rect::new(x + w - 10.0 - stop_w, top_y, stop_w, 22.0);
            let stop_hov = hover.is_some_and(|pt| stop_rect.contains_point(pt));
            let stop_fill = if stop_hov {
                p.surface.lerp(p.cutaway, 0.08)
            } else {
                p.surface
            };
            canvas.fill_rounded_rect(stop_rect, 11.0, stop_fill);
            canvas.stroke_rounded_rect(stop_rect, 11.0, 0.5, p.hairline_strong);
            canvas.fill_rounded_rect(
                Rect::new(stop_rect.x + 8.0, stop_rect.y + 7.5, 7.0, 7.0),
                1.5,
                p.cutaway,
            );
            canvas.draw_text_vcenter(
                stop_rect.x + 19.0,
                stop_rect.y,
                stop_rect.h,
                "Stop",
                TypeScale::LABEL,
                p.ink,
            );
            push_clipped_hit(&mut hits, stop_rect, PopoverAction::StopTask);

            let elapsed = format_elapsed(task.duration_s);
            let elapsed_w = Canvas::measure_text(&elapsed, TypeScale::MONO);
            let elapsed_right = stop_rect.x - 8.0;
            canvas.draw_text_right(elapsed_right, top_y, 22.0, &elapsed, TypeScale::MONO, p.ink2);

            let title_budget = (elapsed_right - elapsed_w - 8.0 - (x + 10.0)).max(40.0);
            let title_txt = Canvas::truncate_tail(&task.title, TypeScale::HEADLINE, title_budget);
            canvas.draw_text_vcenter(x + 10.0, top_y, 22.0, &title_txt, TypeScale::HEADLINE, p.ink);

            // Vertical timeline rail + step rows
            let steps_top = top_y + 22.0 + 8.0;
            if task.steps.len() > 1 {
                let rail_h = (task.steps.len() as f32 * 24.0) - 16.0;
                canvas.draw_hairline_v(x + 10.0 + 7.5, steps_top + 8.0, rail_h, 1.0, p.hairline_strong);
            }
            for (i, step) in task.steps.iter().enumerate() {
                let sy = steps_top + (i as f32) * 24.0;
                draw_step_glyph(&mut canvas, x + 10.0, sy + 4.0, step.status, p.surface_sunken, &p);

                let (right_txt, right_col) = if step.status == StepGlyphStatus::Waiting {
                    (Some(format!("in {} s", state.countdown_s)), p.hold)
                } else if step.total_ms > 0.0 {
                    (Some(format!("{:.1} s", step.total_ms / 1000.0)), p.ink3)
                } else {
                    (None, p.ink3)
                };
                let right_w = right_txt
                    .as_deref()
                    .map(|t| Canvas::measure_text(t, TypeScale::MONO) + 8.0)
                    .unwrap_or(0.0);
                if let Some(rt) = right_txt.as_deref() {
                    canvas.draw_text_right(x + w - 10.0, sy, 24.0, rt, TypeScale::MONO, right_col);
                }

                let text_style = match step.status {
                    StepGlyphStatus::Active | StepGlyphStatus::Waiting => TypeScale::HEADLINE,
                    _ => TypeScale::BODY,
                };
                let text_col = if step.status == StepGlyphStatus::Todo {
                    p.ink3
                } else {
                    p.ink
                };
                let text_budget = (w - 20.0 - 24.0 - right_w).max(40.0);
                let step_label = Canvas::truncate_tail(&step.text, text_style, text_budget);
                canvas.draw_text_vcenter(x + 10.0 + 24.0, sy, 24.0, &step_label, text_style, text_col);
            }

            ay += card_h + Self::PAD;
        }

        // 10c. Recent tasks (up to 3 + "See all")
        {
            draw_divider(&mut canvas, 0.0, ay, CommandBox::WIDTH, &p);
            ay += 1.0 + Self::PAD;

            let hdr = Rect::new(x, ay, w, 16.0);
            if let Some(see_all) = draw_section_header(&mut canvas, hdr, "Recent", Some("See all"), &p) {
                push_clipped_hit(&mut hits, see_all, PopoverAction::OpenHistory);
            }
            ay += 16.0 + 6.0;

            if state.recent.is_empty() {
                canvas.draw_text_vcenter(
                    x,
                    ay,
                    26.0,
                    "Nothing yet. Ask for something above.",
                    TypeScale::CALLOUT,
                    p.ink2,
                );
            } else {
                for task in state.recent.iter().take(3) {
                    let row_rect = Rect::new(x, ay, w, 26.0);
                    if hover.is_some_and(|pt| row_rect.contains_point(pt) && activity_viewport.contains_point(pt)) {
                        canvas.fill_rounded_rect(row_rect.inset(-4.0, 0.0), 6.0, p.ink.with_alpha(0.04));
                    }
                    let glyph = if task.landed {
                        StepGlyphStatus::Done
                    } else {
                        StepGlyphStatus::Failed
                    };
                    draw_step_glyph(&mut canvas, x, ay + 5.0, glyph, p.surface, &p);

                    let age_w = Canvas::measure_text(&task.age_label, TypeScale::CAPTION).max(34.0);
                    canvas.draw_text_right(x + w, ay, 26.0, &task.age_label, TypeScale::CAPTION, p.ink3);
                    let dur = format_duration(task.duration_s);
                    let dur_w = Canvas::measure_text(&dur, TypeScale::MONO);
                    let dur_right = x + w - age_w - 8.0;
                    canvas.draw_text_right(dur_right, ay, 26.0, &dur, TypeScale::MONO, p.ink3);

                    let title_budget = (dur_right - dur_w - 8.0 - (x + 24.0)).max(40.0);
                    let title_txt = Canvas::truncate_middle(&task.title, TypeScale::BODY, title_budget);
                    canvas.draw_text_vcenter(x + 24.0, ay, 26.0, &title_txt, TypeScale::BODY, p.ink);

                    push_clipped_hit(&mut hits, row_rect, PopoverAction::SelectRecentTask(task.id.clone()));
                    ay += 26.0;
                }
            }
        }

        draw_scrollbar(&mut canvas, activity_viewport, act_h, scroll, &p);
        canvas.pop_clip();

        // 11. Footer: hairline divider + History, Settings, Quit
        let footer_top = height - Self::FOOTER_H - 1.0;
        draw_divider(&mut canvas, 0.0, footer_top, CommandBox::WIDTH, &p);
        let fy = footer_top + 1.0;
        let fh = Self::FOOTER_H;

        let hist_w = Canvas::measure_text("History", TypeScale::CALLOUT) + 6.0;
        let hist_rect = Rect::new(x, fy, hist_w, fh);
        draw_link_button(
            &mut canvas,
            hist_rect,
            "History",
            p.ink2,
            hover.is_some_and(|pt| hist_rect.contains_point(pt)),
            false,
        );
        hits.push(hist_rect, PopoverAction::OpenHistory);

        let set_w = Canvas::measure_text("Settings", TypeScale::CALLOUT) + 6.0;
        let set_rect = Rect::new(hist_rect.max_x() + 14.0, fy, set_w, fh);
        draw_link_button(
            &mut canvas,
            set_rect,
            "Settings",
            p.ink2,
            hover.is_some_and(|pt| set_rect.contains_point(pt)),
            false,
        );
        hits.push(set_rect, PopoverAction::OpenSettings);

        let quit_w = Canvas::measure_text("Quit", TypeScale::CALLOUT) + 6.0;
        let quit_rect = Rect::new(x + w - quit_w, fy, quit_w, fh);
        draw_link_button(
            &mut canvas,
            quit_rect,
            "Quit",
            p.ink2,
            hover.is_some_and(|pt| quit_rect.contains_point(pt)),
            false,
        );
        hits.push(quit_rect, PopoverAction::Quit);

        (
            canvas,
            PopoverLayout {
                width: CommandBox::WIDTH,
                height,
                natural_height,
                ask_rect,
                activity_viewport,
                activity_content_height: act_h,
                hits,
            },
        )
    }

    fn measure_wrapped_height(text: &str, style: super::theme::TypeStyle, max_w: f32, max_lines: usize) -> f32 {
        let lines = Canvas::wrap_text(text, style, max_w, max_lines);
        if lines.is_empty() {
            0.0
        } else {
            lines.len() as f32 * style.line_height()
        }
    }

    fn measure_top_height(state: &PopoverState) -> f32 {
        let w = Self::CONTENT_W;
        let mut y = 12.0 + 24.0 + 10.0; // header

        if let Some(note) = &state.brain_note
            && state.status != ConnectionStatus::Connected
        {
            let failed = matches!(state.status, ConnectionStatus::Unreachable(_));
            let retry_w = if failed {
                Canvas::measure_text("Retry", TypeScale::CALLOUT) + 14.0
            } else {
                0.0
            };
            let h = Self::measure_wrapped_height(note, TypeScale::CALLOUT, (w - 18.0 - retry_w).max(40.0), 4).max(16.0);
            y += h + 10.0;
        }
        if state.status == ConnectionStatus::Connected {
            let h = Self::measure_wrapped_height(&state.sending_text, TypeScale::CALLOUT, w - 12.0, 2).max(16.0);
            y += h + 10.0;
        }
        if let Some(offer) = &state.model_offer {
            let note_h = Self::measure_wrapped_height(&offer.note, TypeScale::CALLOUT, w - 38.0, 5).max(16.0);
            y += (10.0 + note_h + 8.0 + 28.0 + 10.0) + 10.0;
        }

        // askField + talkHint
        y += 40.0 + 6.0 + 20.0;

        if let Some((note, dismissable)) = state
            .talk_moved_note
            .as_deref()
            .map(|n| (n, true))
            .or_else(|| state.shortcut_note.as_deref().map(|n| (n, false)))
        {
            let btn_w = Canvas::measure_text(if dismissable { "OK" } else { "Change" }, TypeScale::CALLOUT) + 14.0;
            let nh = Self::measure_wrapped_height(note, TypeScale::CAPTION, (w - 18.0 - btn_w).max(40.0), 3).max(15.0);
            y += 6.0 + nh;
        }
        if let Some(note) = &state.update_note {
            let btns = Canvas::measure_text("Download…", TypeScale::CALLOUT)
                + Canvas::measure_text("Later", TypeScale::CALLOUT)
                + 22.0;
            let nh = Self::measure_wrapped_height(note, TypeScale::CAPTION, (w - 18.0 - btns).max(40.0), 3).max(15.0);
            y += 6.0 + nh;
        }

        // Mode block: top 10 + Live 30 + gap 10 + ModeSegments 28 + gap 7 + mode_note + bottom 12
        let mode_note_h = Self::measure_wrapped_height(state.mode_note(), TypeScale::CALLOUT, w, 3);
        y += 10.0 + 30.0 + 10.0 + 28.0 + 7.0 + mode_note_h + 12.0;
        y
    }

    fn measure_activity_height(state: &PopoverState) -> f32 {
        let w = Self::CONTENT_W;
        let mut h = 0.0;
        if let Some(ans) = &state.answer {
            let text_h = Self::measure_wrapped_height(ans, TypeScale::BODY, w - 20.0, 6);
            h += 1.0 + Self::PAD + (10.0 + 16.0 + 8.0 + text_h + 8.0 + 28.0 + 10.0) + Self::PAD;
        }
        if let Some(task) = &state.current {
            let steps_h = (task.steps.len() as f32) * 24.0;
            h += 1.0 + Self::PAD + 16.0 + 8.0 + (10.0 + 22.0 + 8.0 + steps_h + 10.0) + Self::PAD;
        }
        // Recent section
        let rows_h = if state.recent.is_empty() {
            26.0
        } else {
            (state.recent.len().min(3) as f32) * 26.0
        };
        h += 1.0 + Self::PAD + 16.0 + 6.0 + rows_h + Self::PAD;
        h
    }
}

// ============================================================================
// Sample Fixtures & Shot Renderers (1:1 with Shots.swift)
// ============================================================================

/// Sample Popover fixture matching `Shots.sample()` (`Shots.swift:80-115`).
pub fn sample_popover_state() -> PopoverState {
    PopoverState {
        status: ConnectionStatus::Connected,
        label: BuddyState::Waiting,
        microphone_open: false,
        brain_note: None,
        sending_text: "Sending your screen, voice and app text to OpenAI".to_string(),
        model_offer: None,
        ask_input: TextInputState::new(),
        ask_focused: false,
        listening: false,
        talk_shortcut_display: "Ctrl+Space".to_string(),
        talk_moved_note: None,
        shortcut_note: None,
        update_note: None,
        live: false,
        live_detail: None,
        live_disabled_reason: None,
        mode: InputMode::Background,
        drive_consent: false,
        is_demo_model: false,
        answer: None,
        answer_is_problem: false,
        answer_note: None,
        current: Some(TaskSummary {
            id: "9".to_string(),
            title: "Search for Jev".to_string(),
            landed: false,
            duration_s: 6.0,
            age_label: "now".to_string(),
            steps: vec![
                StepSummary {
                    id: "c1".to_string(),
                    text: "Heard \"search for Jev\"".to_string(),
                    status: StepGlyphStatus::Done,
                    total_ms: 900.0,
                },
                StepSummary {
                    id: "c2".to_string(),
                    text: "Clicked the search field".to_string(),
                    status: StepGlyphStatus::Done,
                    total_ms: 1140.0,
                },
                StepSummary {
                    id: "c3".to_string(),
                    text: "Typed \"Jev\"".to_string(),
                    status: StepGlyphStatus::Done,
                    total_ms: 840.0,
                },
                StepSummary {
                    id: "c4".to_string(),
                    text: "Press Search".to_string(),
                    status: StepGlyphStatus::Waiting,
                    total_ms: 0.0,
                },
                StepSummary {
                    id: "c5".to_string(),
                    text: "Check the results".to_string(),
                    status: StepGlyphStatus::Todo,
                    total_ms: 0.0,
                },
            ],
        }),
        countdown_s: 3,
        recent: vec![
            TaskSummary {
                id: "8".to_string(),
                title: "Search for Jev".to_string(),
                landed: true,
                duration_s: 8.4,
                age_label: "10 m".to_string(),
                steps: Vec::new(),
            },
            TaskSummary {
                id: "7".to_string(),
                title: "Rename the Q4 deck in Explorer".to_string(),
                landed: true,
                duration_s: 14.0,
                age_label: "2 h".to_string(),
                steps: Vec::new(),
            },
            TaskSummary {
                id: "6".to_string(),
                title: "Find the Kitehouse invoice in Mail".to_string(),
                landed: true,
                duration_s: 22.0,
                age_label: "4 h".to_string(),
                steps: Vec::new(),
            },
        ],
        maximum_height: None,
        scroll_offset: 0.0,
        hovered_action: None,
        hover_pos: None,
    }
}

/// Sample Demo-model Popover fixture (`popover-demo` in `Shots.swift:33-40`)
/// showcasing the one-click `ModelOffer` card, Answer card, shortcut notice, and update banner.
pub fn sample_popover_demo_state() -> PopoverState {
    PopoverState {
        status: ConnectionStatus::Off,
        label: BuddyState::Idle,
        microphone_open: false,
        brain_note: None,
        sending_text: "Your screen, voice and app text stay on this PC".to_string(),
        model_offer: Some(ModelOffer {
            provider: Some("ChatGPT plan".to_string()),
            title: "Use my ChatGPT plan".to_string(),
            note: "This is the Demo model. It shows a plan and never clicks or types. You are signed in to ChatGPT in the Codex CLI, so Freefall can use that plan with no API key.".to_string(),
        }),
        ask_input: TextInputState::new(),
        ask_focused: true,
        listening: false,
        talk_shortcut_display: "Ctrl+Shift+Space".to_string(),
        talk_moved_note: Some("Your talk shortcut is now Ctrl+Shift+Space. Windows uses Ctrl+Space for IME switching.".to_string()),
        shortcut_note: None,
        update_note: Some("Freefall 0.3.1 is ready to download.".to_string()),
        live: false,
        live_detail: None,
        live_disabled_reason: None,
        mode: InputMode::DryRun,
        drive_consent: false,
        is_demo_model: true,
        answer: Some("Found 1 match for Jev Lindqvist in Directory.".to_string()),
        answer_is_problem: false,
        answer_note: Some("Copied".to_string()),
        current: None,
        countdown_s: 3,
        recent: Vec::new(),
        maximum_height: None,
        scroll_offset: 0.0,
        hovered_action: None,
        hover_pos: None,
    }
}

/// Render the `360px` Popover sample fixture (at `2×` HiDPI scale) as PNG bytes.
pub fn render_popover_shot(theme: ThemeMode) -> Vec<u8> {
    let state = sample_popover_state();
    let (canvas, _) = PopoverView::render(&state, theme, 2.0, None);
    canvas.encode_png()
}

/// Render the `360px` Demo/Offer Popover fixture (at `2×` HiDPI scale) as PNG bytes.
pub fn render_popover_demo_shot(theme: ThemeMode) -> Vec<u8> {
    let state = sample_popover_demo_state();
    let (canvas, _) = PopoverView::render(&state, theme, 2.0, None);
    canvas.encode_png()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_drive_consent_hit_tests_when_drive_consent_is_off() {
        let mut state = sample_popover_state();
        state.drive_consent = false;
        let (_canvas, layout) = PopoverView::render(&state, ThemeMode::Light, 1.0, None);

        // SelectMode(Drive) remains unavailable, while RequestDriveConsent is hit-testable.
        assert!(
            layout
                .hits
                .rect_of(&PopoverAction::SelectMode(InputMode::Drive))
                .is_none()
        );
        let drive_rect = layout
            .hits
            .rect_of(&PopoverAction::RequestDriveConsent)
            .expect("Drive segment must emit RequestDriveConsent when !drive_consent");
        let hit = layout.hit_test(Point::new(drive_rect.mid_x(), drive_rect.mid_y()));
        assert_eq!(hit, Some(PopoverAction::RequestDriveConsent));

        state.apply_local(&PopoverAction::RequestDriveConsent);
        assert_eq!(state.answer_note.as_deref(), Some("Enable Drive in Settings > Safety"));
        assert_eq!(state.mode, InputMode::Background);
    }

    #[test]
    fn ask_click_focuses_at_local_x_and_reports_ime_caret_dip() {
        let mut state = sample_popover_state();
        state.ask_input = TextInputState::with_text("scroll down");
        let (_canvas, layout) = PopoverView::render(&state, ThemeMode::Dark, 1.0, None);

        // Clicking inside ask_rect emits FocusAskAt(local_x) and moves the caret.
        let w_sc = Canvas::measure_text("sc", TypeScale::BODY);
        let click_pt = Point::new(layout.ask_rect.x + w_sc + 0.1, layout.ask_rect.mid_y());
        let action = layout.hit_test(click_pt).expect("Ask field hit");
        assert!(matches!(action, PopoverAction::FocusAskAt(_)));

        state.apply_local(&action);
        assert!(state.ask_focused);
        assert_eq!(state.ask_input.cursor(), 2);

        // ask_caret_dip returns caret coordinates anchored to layout.ask_rect.
        let (cx, cy, ch) = layout.ask_caret_dip(&state);
        assert!((cx - (layout.ask_rect.x + w_sc)).abs() < 0.5);
        assert_eq!((cy, ch), (layout.ask_rect.y + 8.0, 22.0));

        // Moving hover inside Ask field suppresses redundant hover repaints.
        assert!(state.update_hover(Some(click_pt), &layout));
        assert!(!state.update_hover(Some(Point::new(click_pt.x + 12.0, click_pt.y)), &layout));
    }

    #[test]
    fn sample_popover_shots_still_render_valid_pngs() {
        let light = render_popover_shot(ThemeMode::Light);
        let dark = render_popover_shot(ThemeMode::Dark);
        assert_eq!(&light[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&dark[..8], b"\x89PNG\r\n\x1a\n");
    }
}
