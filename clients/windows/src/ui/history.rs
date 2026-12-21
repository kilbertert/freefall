//! 780x520 6-Clock History Window (1:1 port of macOS `HistoryView.swift`).
//!
//! Features:
//! - Exact `780x520` window with `230px` searchable sidebar (`Search tasks`
//!   case-insensitive title filter, grouped into `Today`, `Yesterday`, `Earlier`).
//! - Exact `detail_task` fallback selection (selected -> first non-active -> first).
//! - Detail header with mode, action count, duration, and total confirmation wait.
//! - Notes card, 6-clock color legend (`See`, `Send`, `Think`, `Act`, `App`,
//!   `Check` + amber diagonal hatch for confirmation `waited_ms`), proportional
//!   `230px x 10px` stacked timing bar per step, `Replay in Dry-run` and `Copy log`.
//! - Crisp Light & Dark `780x520` RGBA+PNG rendering via `render_history_shot`.

use super::settings::{Canvas, FontWeight, GlyphBadgeStatus, measure_text, radius, type_scale, wrap_lines};
pub use super::settings::{HitRegion, Palette, Rect, Rgba, RgbaImage, ThemeMode};

/// Exact macOS History window dimensions (DIPs).
pub const HISTORY_WINDOW_WIDTH: u32 = 780;
pub const HISTORY_WINDOW_HEIGHT: u32 = 520;
pub const HISTORY_SIDEBAR_WIDTH: u32 = 230;

/// Exact stacked timing bar track dimensions from `HistoryView.swift:146,172`.
pub const TIMING_BAR_WIDTH: f32 = 230.0;
pub const TIMING_BAR_HEIGHT: f32 = 10.0;

/// Exact 6-clock display names in plotting order (`HistoryView.swift:125`).
pub const CLOCK_NAMES: [&str; 6] = ["See", "Send", "Think", "Act", "App", "Check"];

/// Exact 6-clock colors for the given Canopy palette (`HistoryView.swift:126`, §7.4).
pub fn clock_colors(p: &Palette) -> [Rgba; 6] {
    [
        p.ink3,
        p.ink3.with_alpha(0.50),
        p.canopy,
        p.canopy_hi.with_alpha(0.60),
        p.sky,
        p.sky.with_alpha(0.45),
    ]
}

// ---------------------------------------------------------------------------
// Data Model (`Step`, `TaskRecord`, `DateGroup`, `BarSegment`)
// ---------------------------------------------------------------------------

/// Status glyph for a step or task row (`Step.Status`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StepStatus {
    Done,
    Active,
    Waiting,
    Todo,
    Failed,
}

impl From<StepStatus> for GlyphBadgeStatus {
    fn from(value: StepStatus) -> Self {
        match value {
            StepStatus::Done => Self::Done,
            StepStatus::Active => Self::Active,
            StepStatus::Waiting => Self::Waiting,
            StepStatus::Todo => Self::Todo,
            StepStatus::Failed => Self::Failed,
        }
    }
}

/// One executed command line and its 6 timing clocks in milliseconds (`Step`).
#[derive(Debug, Clone, PartialEq)]
pub struct HistoryStep {
    pub id: String,
    pub line: String,
    pub text: String,
    pub status: StepStatus,
    pub ok: bool,
    pub via: String,
    pub see: Option<f64>,
    pub send: Option<f64>,
    pub think: Option<f64>,
    pub act: Option<f64>,
    pub app: Option<f64>,
    pub check: Option<f64>,
    /// Confirmation wait inside `act` (ms), rendered with amber diagonal hatch.
    pub waited_ms: Option<f64>,
}

impl HistoryStep {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        id: impl Into<String>,
        line: impl Into<String>,
        text: impl Into<String>,
        status: StepStatus,
        clocks: [Option<f64>; 6],
        waited_ms: Option<f64>,
    ) -> Self {
        Self {
            id: id.into(),
            line: line.into(),
            text: text.into(),
            status,
            ok: status != StepStatus::Failed,
            via: String::new(),
            see: clocks[0],
            send: clocks[1],
            think: clocks[2],
            act: clocks[3],
            app: clocks[4],
            check: clocks[5],
            waited_ms,
        }
    }

    pub fn clock_values(&self) -> [f64; 6] {
        [
            self.see.unwrap_or(0.0).max(0.0),
            self.send.unwrap_or(0.0).max(0.0),
            self.think.unwrap_or(0.0).max(0.0),
            self.act.unwrap_or(0.0).max(0.0),
            self.app.unwrap_or(0.0).max(0.0),
            self.check.unwrap_or(0.0).max(0.0),
        ]
    }

    pub fn total_ms(&self) -> f64 {
        self.clock_values().iter().sum()
    }

    /// Hover tooltip text (`HistoryView.swift:177`): `"See 90 ms  Send 40 ms  ..."`.
    pub fn tooltip(&self) -> String {
        let vals = self.clock_values();
        CLOCK_NAMES
            .iter()
            .zip(vals)
            .map(|(name, ms)| format!("{name} {} ms", ms as i64))
            .collect::<Vec<_>>()
            .join("  ")
    }

    /// Accessibility summary matching `HistoryView.swift:184`.
    pub fn accessibility_label(&self, one_based_index: usize) -> String {
        format!(
            "Action {one_based_index}, {}, {:.1} seconds: think {} milliseconds, act {} milliseconds",
            self.text,
            self.total_ms() / 1000.0,
            self.think.unwrap_or(0.0) as i64,
            self.act.unwrap_or(0.0) as i64,
        )
    }
}

/// One recorded task in History (`TaskRecord`).
#[derive(Debug, Clone, PartialEq)]
pub struct TaskRecord {
    pub id: String,
    pub run: Option<String>,
    pub title: String,
    /// `"active" | "queued" | "done" | "stopped"`.
    pub state: String,
    /// Unix epoch milliseconds when the task started.
    pub started_ms: i64,
    /// Unix epoch milliseconds when the task ended (`None` while running).
    pub ended_ms: Option<i64>,
    pub mode: String,
    pub notes: Vec<String>,
    pub steps: Vec<HistoryStep>,
}

impl TaskRecord {
    pub fn duration_s(&self, now_ms: i64) -> f64 {
        let end = self.ended_ms.unwrap_or(now_ms);
        ((end - self.started_ms).max(0) as f64) / 1000.0
    }

    pub fn landed(&self) -> bool {
        self.state == "done"
    }

    pub fn sidebar_status(&self) -> StepStatus {
        if self.state == "active" {
            StepStatus::Active
        } else if self.landed() {
            StepStatus::Done
        } else {
            StepStatus::Failed
        }
    }

    pub fn total_waited_ms(&self) -> f64 {
        self.steps.iter().filter_map(|s| s.waited_ms).filter(|w| *w > 0.0).sum()
    }
}

/// Sidebar date section groups (`HistoryView.swift:30`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DateGroup {
    Today,
    Yesterday,
    Earlier,
}

impl DateGroup {
    pub const fn title(self) -> &'static str {
        match self {
            Self::Today => "Today",
            Self::Yesterday => "Yesterday",
            Self::Earlier => "Earlier",
        }
    }
}

/// One visual bar segment inside a step's `230px` proportional stacked timing bar.
#[derive(Debug, Clone, PartialEq)]
pub struct BarSegment {
    /// Clock index `0..6` (`See`, `Send`, `Think`, `Act`, `App`, `Check`).
    pub clock_index: usize,
    pub x_offset: f32,
    pub width: f32,
    /// True only for the confirmation-wait portion of `Act`, drawn with amber diagonal hatch.
    pub is_waited_hatch: bool,
}

// ---------------------------------------------------------------------------
// Pure Filtering, Grouping, Fallback Selection, Formatting & Bar Geometry
// ---------------------------------------------------------------------------

/// Trims leading/trailing whitespace from the sidebar search query (`HistoryView.swift:15`).
pub fn search_term(query: &str) -> &str {
    query.trim()
}

/// Case-insensitive title substring filter (`HistoryView.swift:19`).
pub fn filter_tasks<'a>(tasks: &'a [TaskRecord], query: &str) -> Vec<&'a TaskRecord> {
    let term = search_term(query);
    if term.is_empty() {
        return tasks.iter().collect();
    }
    let needle = term.to_lowercase();
    tasks
        .iter()
        .filter(|t| t.title.to_lowercase().contains(&needle))
        .collect()
}

/// Classifies a timestamp into `Today`, `Yesterday`, or `Earlier` relative to `now_ms`.
pub fn classify_day(started_ms: i64, now_ms: i64, tz_offset_s: i32) -> DateGroup {
    let day = |ms: i64| -> i64 { (ms.div_euclid(1000) + i64::from(tz_offset_s)).div_euclid(86_400) };
    let diff = day(now_ms) - day(started_ms);
    match diff {
        0 => DateGroup::Today,
        1 => DateGroup::Yesterday,
        _ => DateGroup::Earlier,
    }
}

/// Filters and groups tasks into non-empty `Today`, `Yesterday`, `Earlier` sections.
pub fn group_tasks<'a>(
    tasks: &'a [TaskRecord],
    query: &str,
    now_ms: i64,
    tz_offset_s: i32,
) -> Vec<(DateGroup, Vec<&'a TaskRecord>)> {
    let mut today = Vec::new();
    let mut yesterday = Vec::new();
    let mut earlier = Vec::new();
    for t in filter_tasks(tasks, query) {
        match classify_day(t.started_ms, now_ms, tz_offset_s) {
            DateGroup::Today => today.push(t),
            DateGroup::Yesterday => yesterday.push(t),
            DateGroup::Earlier => earlier.push(t),
        }
    }
    [
        (DateGroup::Today, today),
        (DateGroup::Yesterday, yesterday),
        (DateGroup::Earlier, earlier),
    ]
    .into_iter()
    .filter(|(_, items)| !items.is_empty())
    .collect()
}

/// Exact `HistoryView.detailTask` fallback selection:
/// selected visible task -> first visible non-active task -> first visible task.
pub fn detail_task<'a>(tasks: &'a [TaskRecord], query: &str, selection: Option<&str>) -> Option<&'a TaskRecord> {
    let visible = filter_tasks(tasks, query);
    if let Some(sel) = selection
        && let Some(found) = visible.iter().copied().find(|t| t.id == sel)
    {
        return Some(found);
    }
    visible
        .iter()
        .copied()
        .find(|t| t.state != "active")
        .or_else(|| visible.first().copied())
}

/// Exact `Components.swift:formatDuration` formatting.
pub fn format_duration(seconds: f64) -> String {
    let s = seconds.max(0.0);
    if s < 10.0 {
        format!("{s:.1} s")
    } else if s < 60.0 {
        format!("{s:.0} s")
    } else if s < 3600.0 {
        format!("{:.0} min", s / 60.0)
    } else {
        format!("{:.0} h", s / 3600.0)
    }
}

/// Formats short 12-hour clock time (e.g. `"9:42 AM"` or `"2:15 PM"`).
pub fn format_time_short(epoch_ms: i64, tz_offset_s: i32) -> String {
    let secs = (epoch_ms.div_euclid(1000) + i64::from(tz_offset_s)).rem_euclid(86_400);
    let hour24 = (secs / 3600) as u32;
    let minute = ((secs % 3600) / 60) as u32;
    let suffix = if hour24 < 12 { "AM" } else { "PM" };
    let hour12 = match hour24 % 12 {
        0 => 12,
        h => h,
    };
    format!("{hour12}:{minute:02} {suffix}")
}

/// Formats short calendar date for `Earlier` tasks (e.g. `"14 Dec"`).
pub fn format_day_label(started_ms: i64, now_ms: i64, tz_offset_s: i32) -> String {
    match classify_day(started_ms, now_ms, tz_offset_s) {
        DateGroup::Today => "Today".into(),
        DateGroup::Yesterday => "Yesterday".into(),
        DateGroup::Earlier => {
            let days = (started_ms.div_euclid(1000) + i64::from(tz_offset_s)).div_euclid(86_400);
            let (_, month, day) = civil_from_days(days);
            const MONTHS: [&str; 12] = [
                "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
            ];
            let m = MONTHS.get((month - 1) as usize).copied().unwrap_or("Jan");
            format!("{day} {m}")
        }
    }
}

/// Howard Hinnant's civil-from-days algorithm (UTC proleptic Gregorian, zero external deps).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m as u32, d as u32)
}

fn title_case_mode(mode: &str) -> String {
    let mut chars = mode.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
    }
}

/// Exact detail metadata line (`HistoryView.swift:116-123`).
pub fn meta_line(task: &TaskRecord, now_ms: i64, tz_offset_s: i32) -> String {
    let day = format_day_label(task.started_ms, now_ms, tz_offset_s);
    let time = format_time_short(task.started_ms, tz_offset_s);
    let waited = task.total_waited_ms();
    let mut s = format!(
        "{day} {time} · {} · {} actions · {:.1} s",
        title_case_mode(&task.mode),
        task.steps.len(),
        task.duration_s(now_ms),
    );
    if waited > 0.0 {
        s.push_str(&format!(", {:.1} s of it waiting for you", waited / 1000.0));
    }
    s
}

/// Exact TSV log export (`HistoryView.swift:104`).
pub fn format_tsv_log(task: &TaskRecord) -> String {
    task.steps
        .iter()
        .map(|s| format!("{}\t{:.2} s", s.line, s.total_ms() / 1000.0))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Computes exact proportional stacked timing bar segments inside `TIMING_BAR_WIDTH` (`230px`).
pub fn step_bar_segments(step: &HistoryStep, max_step_ms: f64) -> Vec<BarSegment> {
    let scale = max_step_ms.max(1.0);
    let values = step.clock_values();
    let width = TIMING_BAR_WIDTH as f64;
    let mut x = 0.0_f32;
    let mut segs = Vec::new();
    for (i, val) in values.iter().copied().enumerate() {
        let w = (val / scale * width).max(0.0);
        if w <= 0.0 {
            continue;
        }
        if !segs.is_empty() {
            x += 1.0; // 1 px spacing between clocks
        }
        if i == 3
            && let Some(waited) = step.waited_ms
            && waited > 0.0
        {
            let ww = (waited / scale * width).min(w);
            let active_w = (w - ww).max(1.0) as f32;
            let wait_w = ww as f32;
            segs.push(BarSegment {
                clock_index: 3,
                x_offset: x,
                width: active_w,
                is_waited_hatch: false,
            });
            x += active_w;
            if wait_w > 0.0 {
                segs.push(BarSegment {
                    clock_index: 3,
                    x_offset: x,
                    width: wait_w,
                    is_waited_hatch: true,
                });
                x += wait_w;
            }
        } else {
            let sw = w.max(1.5) as f32;
            segs.push(BarSegment {
                clock_index: i,
                x_offset: x,
                width: sw,
                is_waited_hatch: false,
            });
            x += sw;
        }
    }
    segs
}

// ---------------------------------------------------------------------------
// Interactive History Window State, Actions & Effects
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct HistoryState {
    pub tasks: Vec<TaskRecord>,
    pub selection: Option<String>,
    pub query: String,
    pub now_ms: i64,
    pub tz_offset_s: i32,
    pub copied_feedback: bool,
}

impl Default for HistoryState {
    fn default() -> Self {
        Self {
            tasks: Vec::new(),
            selection: None,
            query: String::new(),
            now_ms: 1_765_963_200_000, // 2025-12-17 09:20:00 UTC
            tz_offset_s: 0,
            copied_feedback: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HistoryAction {
    SetQuery(String),
    SelectTask(String),
    ReplaySelectedInDryRun,
    CopySelectedLog,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HistoryEffect {
    /// Switches mode to `DryRun` and dispatches task with `replay: true` (never saved to memory!).
    ReplayInDryRun { title: String, replay: bool },
    /// Copies TSV timing log (`line\t%.2f s`) to Windows clipboard.
    CopyLog(String),
}

impl HistoryState {
    pub fn visible_groups(&self) -> Vec<(DateGroup, Vec<&TaskRecord>)> {
        group_tasks(&self.tasks, &self.query, self.now_ms, self.tz_offset_s)
    }

    pub fn active_detail(&self) -> Option<&TaskRecord> {
        detail_task(&self.tasks, &self.query, self.selection.as_deref())
    }

    pub fn empty_state_message(&self) -> &'static str {
        if search_term(&self.query).is_empty() {
            "No tasks yet"
        } else {
            "No tasks match your search"
        }
    }

    pub fn apply(&mut self, action: HistoryAction) -> Vec<HistoryEffect> {
        let mut effects = Vec::new();
        match action {
            HistoryAction::SetQuery(q) => {
                self.query = q;
                self.copied_feedback = false;
            }
            HistoryAction::SelectTask(id) => {
                self.selection = Some(id);
                self.copied_feedback = false;
            }
            HistoryAction::ReplaySelectedInDryRun => {
                if let Some(t) = self.active_detail() {
                    effects.push(HistoryEffect::ReplayInDryRun {
                        title: t.title.clone(),
                        replay: true,
                    });
                }
            }
            HistoryAction::CopySelectedLog => {
                if let Some(tsv) = self.active_detail().map(format_tsv_log) {
                    self.copied_feedback = true;
                    effects.push(HistoryEffect::CopyLog(tsv));
                }
            }
        }
        effects
    }

    /// Appends a printable character to the sidebar `"Search tasks"` query.
    pub fn on_char(&mut self, ch: char) -> bool {
        if ch.is_control() {
            return false;
        }
        self.query.push(ch);
        self.copied_feedback = false;
        true
    }

    /// Removes the last character from the sidebar `"Search tasks"` query.
    pub fn on_backspace(&mut self) -> bool {
        let removed = self.query.pop().is_some();
        if removed {
            self.copied_feedback = false;
        }
        removed
    }

    /// Pastes clipboard text (`Ctrl+V`) into the sidebar `"Search tasks"` query (stripping control chars).
    pub fn on_paste(&mut self, text: &str) -> bool {
        let sanitized: String = text.chars().filter(|c| !c.is_control()).collect();
        if sanitized.is_empty() {
            return false;
        }
        self.query.push_str(&sanitized);
        self.copied_feedback = false;
        true
    }

    /// Clears the sidebar `"Search tasks"` query.
    pub fn clear_query(&mut self) -> bool {
        if self.query.is_empty() {
            return false;
        }
        self.query.clear();
        self.copied_feedback = false;
        true
    }
}

/// View-local interactive state for the History window (scroll offsets, hover-diff,
/// and search field focus/select-all) kept separate from projected [`HistoryState`].
#[derive(Debug, Clone, PartialEq, Default)]
pub struct HistoryViewInteraction {
    pub sidebar_scroll: f32,
    pub detail_scroll: f32,
    pub hover_id: Option<String>,
    pub search_focused: bool,
    pub search_selected_all: bool,
}

impl HistoryViewInteraction {
    /// Focuses or blurs the `"Search tasks"` input.
    pub fn focus_search(&mut self, focused: bool) -> bool {
        if self.search_focused != focused || self.search_selected_all {
            self.search_focused = focused;
            self.search_selected_all = false;
            true
        } else {
            false
        }
    }

    /// Resets detail pane scroll (e.g. when selecting a different task).
    pub fn reset_detail_scroll(&mut self) {
        self.detail_scroll = 0.0;
    }

    /// Scrolls either the sidebar (`x < HISTORY_SIDEBAR_WIDTH`) or detail pane (`x >= HISTORY_SIDEBAR_WIDTH`),
    /// clamped to exact content bounds. Returns `true` ONLY when the scroll offset actually changed.
    pub fn on_mouse_wheel(&mut self, x: f32, _y: f32, delta_y: f32, layout: &HistoryLayout) -> bool {
        let sb = HISTORY_SIDEBAR_WIDTH as f32;
        if x < sb {
            let max_scroll = (layout.sidebar_content_height - layout.sidebar_viewport.h).max(0.0);
            let next = (self.sidebar_scroll + delta_y).clamp(0.0, max_scroll);
            if (next - self.sidebar_scroll).abs() > f32::EPSILON {
                self.sidebar_scroll = next;
                true
            } else {
                false
            }
        } else {
            let max_scroll = (layout.detail_content_height - layout.detail_viewport.h).max(0.0);
            let next = (self.detail_scroll + delta_y).clamp(0.0, max_scroll);
            if (next - self.detail_scroll).abs() > f32::EPSILON {
                self.detail_scroll = next;
                true
            } else {
                false
            }
        }
    }

    /// Updates hovered hit region against `layout`. Returns `true` ONLY when the hovered control ID changes
    /// (suppressing redundant mouse-move repaints).
    pub fn on_mouse_move(&mut self, x: f32, y: f32, layout: &HistoryLayout) -> bool {
        let next = layout.hit_test(x, y).map(str::to_string);
        if next != self.hover_id {
            self.hover_id = next;
            true
        } else {
            false
        }
    }

    /// Selects all text in `"Search tasks"` (`Ctrl+A`).
    pub fn on_select_all(&mut self, state: &HistoryState) -> bool {
        if state.query.is_empty() {
            return false;
        }
        self.search_focused = true;
        self.search_selected_all = true;
        true
    }

    /// Inserts a character into `"Search tasks"` (replacing selection when `search_selected_all` is set).
    pub fn on_char(&mut self, state: &mut HistoryState, ch: char) -> bool {
        if ch.is_control() {
            return false;
        }
        self.search_focused = true;
        if self.search_selected_all {
            state.query.clear();
            self.search_selected_all = false;
        }
        let changed = state.on_char(ch);
        if changed {
            self.sidebar_scroll = 0.0;
        }
        changed
    }

    /// Pastes clipboard text (`Ctrl+V`) into `"Search tasks"` (replacing selection when `search_selected_all` is set).
    pub fn on_paste(&mut self, state: &mut HistoryState, text: &str) -> bool {
        let sanitized: String = text.chars().filter(|c| !c.is_control()).collect();
        if sanitized.is_empty() {
            return false;
        }
        self.search_focused = true;
        if self.search_selected_all {
            state.query.clear();
            self.search_selected_all = false;
        }
        let changed = state.on_paste(&sanitized);
        if changed {
            self.sidebar_scroll = 0.0;
        }
        changed
    }

    /// Handles Backspace in `"Search tasks"` (clears entire query when `search_selected_all` is set).
    pub fn on_backspace(&mut self, state: &mut HistoryState) -> bool {
        let changed = if self.search_selected_all {
            self.search_selected_all = false;
            state.clear_query()
        } else {
            state.on_backspace()
        };
        if changed {
            self.sidebar_scroll = 0.0;
        }
        changed
    }

    /// Handles Delete in `"Search tasks"` when all text is selected.
    pub fn on_delete(&mut self, state: &mut HistoryState) -> bool {
        if !self.search_selected_all {
            return false;
        }
        self.search_selected_all = false;
        let changed = state.clear_query();
        if changed {
            self.sidebar_scroll = 0.0;
        }
        changed
    }
}

#[derive(Debug, Clone, Default)]
pub struct HistoryLayout {
    pub hit_regions: Vec<HitRegion>,
    pub sidebar_viewport: Rect,
    pub sidebar_content_height: f32,
    pub detail_viewport: Rect,
    pub detail_content_height: f32,
}

impl HistoryLayout {
    pub fn hit_test(&self, x: f32, y: f32) -> Option<&str> {
        self.hit_regions
            .iter()
            .rev()
            .find(|r| r.rect.contains(x, y))
            .map(|r| r.id.as_str())
    }

    pub fn rect_of(&self, id: &str) -> Option<Rect> {
        self.hit_regions.iter().rev().find(|r| r.id == id).map(|r| r.rect)
    }
}

// ---------------------------------------------------------------------------
// Sample History Data (matching macOS `Shots.swift:94-113`) & 780x520 Renderer
// ---------------------------------------------------------------------------

/// Realistic sample History state with `Today`, `Yesterday`, and `Earlier` groups
/// and a completed task featuring all 6 clocks + `3000 ms` confirmation wait hatch.
pub fn sample_history_state() -> HistoryState {
    // Fixed timestamp: 2025-12-17 09:52:00 UTC
    let now_ms: i64 = 1_765_965_120_000;
    let active = TaskRecord {
        id: "9".into(),
        run: Some("s1/9".into()),
        title: "Search for Jev".into(),
        state: "active".into(),
        started_ms: now_ms - 6_000,
        ended_ms: None,
        mode: "background".into(),
        notes: Vec::new(),
        steps: vec![
            HistoryStep::new(
                "c1",
                "say \"search for Jev\"",
                "Heard \"search for Jev\"",
                StepStatus::Done,
                [Some(120.0), Some(60.0), Some(520.0), Some(40.0), Some(80.0), Some(80.0)],
                None,
            ),
            HistoryStep::new(
                "c2",
                "click 712 116",
                "Clicked the search field",
                StepStatus::Done,
                [
                    Some(90.0),
                    Some(40.0),
                    Some(610.0),
                    Some(60.0),
                    Some(210.0),
                    Some(130.0),
                ],
                None,
            ),
            HistoryStep::new(
                "c3",
                "type \"Jev\"",
                "Typed \"Jev\"",
                StepStatus::Done,
                [Some(80.0), Some(40.0), Some(430.0), Some(90.0), Some(120.0), Some(80.0)],
                None,
            ),
            HistoryStep::new(
                "c4",
                "click 852 116",
                "Press Search",
                StepStatus::Waiting,
                [None, None, None, None, None, None],
                None,
            ),
        ],
    };

    let t1 = TaskRecord {
        id: "8".into(),
        run: Some("s1/8".into()),
        title: "Search for Jev".into(),
        state: "done".into(),
        started_ms: now_ms - 600_000,
        ended_ms: Some(now_ms - 591_600),
        mode: "background".into(),
        notes: vec![
            "Typed Jev in Directory and pressed Search after the 3 s confirm. One result, Jev Lindqvist.".into(),
        ],
        steps: vec![
            HistoryStep::new(
                "a1",
                "click 712 116",
                "Clicked the search field",
                StepStatus::Done,
                [
                    Some(90.0),
                    Some(40.0),
                    Some(610.0),
                    Some(120.0),
                    Some(180.0),
                    Some(100.0),
                ],
                None,
            ),
            HistoryStep::new(
                "a2",
                "type \"Jev\"",
                "Typed into the field",
                StepStatus::Done,
                [Some(80.0), Some(40.0), Some(430.0), Some(90.0), Some(120.0), Some(80.0)],
                None,
            ),
            HistoryStep::new(
                "a3",
                "click 852 116",
                "Pressed Search",
                StepStatus::Done,
                [
                    Some(90.0),
                    Some(40.0),
                    Some(410.0),
                    Some(3260.0),
                    Some(120.0),
                    Some(100.0),
                ],
                Some(3000.0),
            ),
            HistoryStep::new(
                "a4",
                "check \"Results for Jev\"",
                "Confirmed one result",
                StepStatus::Done,
                [Some(60.0), Some(30.0), Some(300.0), Some(0.0), Some(0.0), Some(70.0)],
                None,
            ),
        ],
    };

    let t2 = TaskRecord {
        id: "7".into(),
        run: Some("s1/7".into()),
        title: "Rename the Q4 deck in Explorer".into(),
        state: "done".into(),
        started_ms: now_ms - 7_200_000,
        ended_ms: Some(now_ms - 7_186_000),
        mode: "background".into(),
        notes: Vec::new(),
        steps: Vec::new(),
    };

    let t3 = TaskRecord {
        id: "6".into(),
        run: Some("s1/6".into()),
        title: "Find the Kitehouse invoice in Mail".into(),
        state: "done".into(),
        started_ms: now_ms - 14_400_000,
        ended_ms: Some(now_ms - 14_378_000),
        mode: "dry-run".into(),
        notes: Vec::new(),
        steps: Vec::new(),
    };

    let t4 = TaskRecord {
        id: "5".into(),
        run: Some("s1/5".into()),
        title: "Book Thursday 3 pm with Sam".into(),
        state: "stopped".into(),
        started_ms: now_ms - 90_000_000, // Yesterday
        ended_ms: Some(now_ms - 89_991_000),
        mode: "background".into(),
        notes: Vec::new(),
        steps: Vec::new(),
    };

    let t5 = TaskRecord {
        id: "4".into(),
        run: Some("s1/4".into()),
        title: "Export quarterly summary PDF".into(),
        state: "done".into(),
        started_ms: now_ms - 270_000_000, // Earlier (3 days ago)
        ended_ms: Some(now_ms - 269_982_000),
        mode: "background".into(),
        notes: Vec::new(),
        steps: Vec::new(),
    };

    HistoryState {
        tasks: vec![active, t1, t2, t3, t4, t5],
        selection: None, // deliberately None to exercise detail_task fallback -> t1 ("8")!
        query: String::new(),
        now_ms,
        tz_offset_s: 0,
        copied_feedback: false,
    }
}

/// Renders a crisp `780x520` History RGBA image and returns its layout hit-regions.
pub fn render_history_rgba(state: &HistoryState, theme: ThemeMode) -> (RgbaImage, HistoryLayout) {
    render_history_rgba_interactive(state, &HistoryViewInteraction::default(), theme)
}

/// Renders a crisp `780x520` History RGBA image with scroll offsets, search focus/selection,
/// and subtle hover highlights.
pub fn render_history_rgba_interactive(
    state: &HistoryState,
    interaction: &HistoryViewInteraction,
    theme: ThemeMode,
) -> (RgbaImage, HistoryLayout) {
    render_history_rgba_scaled(state, interaction, theme, 1.0)
}

/// Renders a HiDPI History RGBA image at `scale` (clamped to `1.0..=4.0`) while keeping
/// `HistoryLayout` hit regions and scroll bounds in logical `780x520` DIPs.
pub fn render_history_rgba_scaled(
    state: &HistoryState,
    interaction: &HistoryViewInteraction,
    theme: ThemeMode,
    scale: f32,
) -> (RgbaImage, HistoryLayout) {
    let scale = if scale.is_finite() { scale.clamp(1.0, 4.0) } else { 1.0 };
    let p = Palette::for_theme(theme);
    let mut c = Canvas::new_scaled(HISTORY_WINDOW_WIDTH, HISTORY_WINDOW_HEIGHT, scale, p.surface);
    let mut layout = HistoryLayout::default();

    let w = HISTORY_WINDOW_WIDTH as f32;
    let h = HISTORY_WINDOW_HEIGHT as f32;
    let sb = HISTORY_SIDEBAR_WIDTH as f32;

    // 1. Sidebar (`230px`)
    c.fill_rect(0.0, 0.0, sb, h, p.surface_sunken);
    c.fill_rect(sb, 0.0, 1.0, h, p.hairline);

    c.draw_drop_mark(14.0, 14.0, 16.0, &p);
    c.draw_text(
        36.0,
        16.0,
        "History",
        type_scale::HEADLINE,
        FontWeight::Semibold,
        false,
        p.ink,
    );

    // Search input ("Search tasks")
    let search_rect = Rect::new(12.0, 42.0, sb - 24.0, 26.0);
    c.fill_rounded_rect(search_rect, radius::FIELD, p.surface);
    c.stroke_rounded_rect(
        search_rect,
        radius::FIELD,
        if interaction.search_focused { 1.5 } else { 0.85 },
        if interaction.search_focused {
            p.canopy
        } else {
            p.hairline_strong
        },
    );
    // Magnifying glass icon
    c.stroke_circle(search_rect.x + 12.0, search_rect.y + 12.0, 3.8, 1.2, p.ink3);
    c.draw_line(
        search_rect.x + 14.8,
        search_rect.y + 14.8,
        search_rect.x + 17.8,
        search_rect.y + 17.8,
        1.2,
        p.ink3,
    );
    if interaction.search_selected_all && !state.query.is_empty() {
        let sel_w = measure_text(&state.query, type_scale::CALLOUT, FontWeight::Regular, false)
            .min(search_rect.w - 30.0)
            .max(4.0);
        c.fill_rounded_rect(
            Rect::new(
                search_rect.x + 22.0,
                search_rect.y + 4.0,
                sel_w + 4.0,
                search_rect.h - 8.0,
            ),
            3.0,
            p.canopy.with_alpha(0.22),
        );
    }
    let (search_display, search_col) = if state.query.is_empty() {
        ("Search tasks", p.ink3)
    } else {
        (state.query.as_str(), p.ink)
    };
    c.draw_text_truncated(
        search_rect.x + 24.0,
        search_rect.y + 7.5,
        search_rect.w - 30.0,
        search_display,
        type_scale::CALLOUT,
        FontWeight::Regular,
        false,
        search_col,
    );
    if interaction.search_focused && !interaction.search_selected_all {
        let tw = if state.query.is_empty() {
            0.0
        } else {
            measure_text(&state.query, type_scale::CALLOUT, FontWeight::Regular, false)
        };
        let cx = (search_rect.x + 25.0 + tw).min(search_rect.right() - 5.0);
        c.fill_rect(cx, search_rect.y + 5.0, 1.4, search_rect.h - 10.0, p.canopy);
    }
    layout.hit_regions.push(HitRegion {
        id: "history:search".into(),
        rect: search_rect,
    });

    // Sidebar grouped task rows (scrollable)
    let selected_task = state.active_detail();
    let selected_id = selected_task.map(|t| t.id.as_str());
    let groups = state.visible_groups();
    let sidebar_viewport = Rect::new(0.0, 74.0, sb, h - 76.0);
    layout.sidebar_viewport = sidebar_viewport;
    c.set_clip(Some(sidebar_viewport));
    let sy_start = 78.0 - interaction.sidebar_scroll;
    let mut sy = sy_start;
    for (group, items) in groups {
        c.draw_text(
            14.0,
            sy,
            group.title(),
            type_scale::CAPTION,
            FontWeight::Medium,
            false,
            p.ink3,
        );
        sy += 17.0;
        for task in items {
            let row_rect = Rect::new(8.0, sy, sb - 16.0, 38.0);
            if row_rect.bottom() > sidebar_viewport.y && row_rect.y < sidebar_viewport.bottom() {
                let visible_y = row_rect.y.max(sidebar_viewport.y);
                let visible_bottom = row_rect.bottom().min(sidebar_viewport.bottom());
                layout.hit_regions.push(HitRegion {
                    id: format!("history:task:{}", task.id),
                    rect: Rect::new(row_rect.x, visible_y, row_rect.w, (visible_bottom - visible_y).max(0.0)),
                });
            }
            let is_selected = selected_id == Some(task.id.as_str());
            if is_selected {
                c.fill_rounded_rect(row_rect, 7.0, p.canopy_soft);
                c.fill_rounded_rect(Rect::new(row_rect.x, row_rect.y + 7.0, 3.0, 24.0), 1.5, p.canopy);
            }
            c.draw_step_glyph(row_rect.x + 14.0, row_rect.y + 19.0, task.sidebar_status().into(), &p);
            let dur = format_duration(task.duration_s(state.now_ms));
            let dur_w = measure_text(&dur, type_scale::MONO, FontWeight::Regular, true);
            let title_max_w = (row_rect.w - 34.0 - dur_w - 10.0).max(40.0);
            c.draw_text_truncated(
                row_rect.x + 28.0,
                row_rect.y + 6.0,
                title_max_w,
                &task.title,
                type_scale::CALLOUT,
                if is_selected {
                    FontWeight::Semibold
                } else {
                    FontWeight::Regular
                },
                false,
                p.ink,
            );
            let short_time = format_time_short(task.started_ms, state.tz_offset_s);
            c.draw_text(
                row_rect.x + 28.0,
                row_rect.y + 22.0,
                &short_time,
                type_scale::CAPTION - 0.5,
                FontWeight::Regular,
                false,
                p.ink3,
            );
            c.draw_text(
                row_rect.right() - dur_w - 8.0,
                row_rect.y + 13.0,
                &dur,
                type_scale::MONO,
                FontWeight::Regular,
                true,
                p.ink3,
            );
            sy += 41.0;
        }
        sy += 6.0;
    }
    layout.sidebar_content_height = (sy - sy_start + 8.0).max(0.0);
    if layout.sidebar_content_height > sidebar_viewport.h {
        let track_h = sidebar_viewport.h - 8.0;
        let thumb_h = ((sidebar_viewport.h / layout.sidebar_content_height) * track_h).clamp(24.0, track_h);
        let max_scroll = (layout.sidebar_content_height - sidebar_viewport.h).max(1.0);
        let ratio = (interaction.sidebar_scroll / max_scroll).clamp(0.0, 1.0);
        let thumb_y = sidebar_viewport.y + 4.0 + ratio * (track_h - thumb_h);
        c.fill_rounded_rect(
            Rect::new(sb - 6.0, thumb_y, 3.5, thumb_h),
            1.75,
            p.ink3.with_alpha(0.35),
        );
    }
    c.set_clip(None);

    // 2. Detail pane (`550px`, scrollable)
    let detail_viewport = Rect::new(sb + 1.0, 1.0, w - sb - 2.0, h - 2.0);
    layout.detail_viewport = detail_viewport;
    let dx = sb + 20.0; // 250
    let dw = w - sb - 40.0; // 510
    c.set_clip(Some(detail_viewport));
    if let Some(task) = selected_task {
        let dy_start = 20.0 - interaction.detail_scroll;
        let dy_end = draw_history_detail(&mut c, task, state, &p, dx, dy_start, dw, &mut layout);
        layout.detail_content_height = (dy_end - dy_start + 36.0).max(0.0);
        if layout.detail_content_height > detail_viewport.h {
            let track_h = detail_viewport.h - 12.0;
            let thumb_h = ((detail_viewport.h / layout.detail_content_height) * track_h).clamp(28.0, track_h);
            let max_scroll = (layout.detail_content_height - detail_viewport.h).max(1.0);
            let ratio = (interaction.detail_scroll / max_scroll).clamp(0.0, 1.0);
            let thumb_y = detail_viewport.y + 6.0 + ratio * (track_h - thumb_h);
            c.fill_rounded_rect(Rect::new(w - 8.0, thumb_y, 4.0, thumb_h), 2.0, p.ink3.with_alpha(0.35));
        }
    } else {
        layout.detail_content_height = 0.0;
        let msg = state.empty_state_message();
        let tw = measure_text(msg, type_scale::BODY, FontWeight::Regular, false);
        c.draw_text(
            sb + (w - sb - tw) * 0.5,
            h * 0.5 - 8.0,
            msg,
            type_scale::BODY,
            FontWeight::Regular,
            false,
            p.ink2,
        );
    }
    c.set_clip(None);

    // Subtle hover highlight on hovered control (zero pixel diff when hover_id is None).
    if let Some(hover_id) = interaction.hover_id.as_deref()
        && let Some(r) = layout.rect_of(hover_id)
    {
        let rad = (r.h * 0.25).min(7.0);
        c.fill_rounded_rect(r, rad, p.canopy.with_alpha(0.08));
        c.stroke_rounded_rect(r, rad, 1.0, p.canopy.with_alpha(0.45));
    }

    c.stroke_rounded_rect(Rect::new(0.5, 0.5, w - 1.0, h - 1.0), radius::WINDOW, 1.0, p.hairline);
    (c.into_image(), layout)
}

#[allow(clippy::too_many_arguments)]
fn draw_history_detail(
    c: &mut Canvas,
    task: &TaskRecord,
    state: &HistoryState,
    p: &Palette,
    x: f32,
    mut y: f32,
    w: f32,
    layout: &mut HistoryLayout,
) -> f32 {
    // Header: Title + metadata line
    c.draw_text_truncated(
        x,
        y,
        w,
        &task.title,
        type_scale::TITLE,
        FontWeight::Semibold,
        false,
        p.ink,
    );
    y += 22.0;
    let meta = meta_line(task, state.now_ms, state.tz_offset_s);
    c.draw_text_truncated(x, y, w, &meta, type_scale::CAPTION, FontWeight::Medium, false, p.ink2);
    y += 22.0;

    // Optional Notes card (`surfaceSunken`, rx = 10, padding 12)
    if !task.notes.is_empty() {
        let joined = task.notes.join(" ");
        let lines = wrap_lines(&joined, w - 24.0, 3, type_scale::CALLOUT, FontWeight::Regular, false);
        let box_h = 20.0 + lines.len() as f32 * 16.0;
        let card = Rect::new(x, y, w, box_h);
        c.fill_rounded_rect(card, radius::CARD, p.surface_sunken);
        for (i, line) in lines.iter().enumerate() {
            c.draw_text(
                x + 12.0,
                y + 10.0 + i as f32 * 16.0,
                line,
                type_scale::CALLOUT,
                FontWeight::Regular,
                false,
                p.ink2,
            );
        }
        y = card.bottom() + 14.0;
    }

    // 6-Clock Legend + Amber Hatch ("Waited for you")
    let colors = clock_colors(p);
    let mut lx = x;
    for (i, name) in CLOCK_NAMES.iter().enumerate() {
        c.fill_rounded_rect(Rect::new(lx, y + 1.5, 8.0, 8.0), 2.0, colors[i]);
        c.draw_text(
            lx + 12.0,
            y,
            name,
            type_scale::CAPTION,
            FontWeight::Medium,
            false,
            p.ink2,
        );
        lx += 12.0 + measure_text(name, type_scale::CAPTION, FontWeight::Medium, false) + 12.0;
    }
    c.draw_hatch_rounded(Rect::new(lx, y + 1.5, 8.0, 8.0), 2.0, p);
    c.draw_text(
        lx + 12.0,
        y,
        "Waited for you",
        type_scale::CAPTION,
        FontWeight::Medium,
        false,
        p.ink2,
    );
    y += 22.0;

    // Action rows with proportional 230px x 10px stacked timing bars
    let max_step_ms = task.steps.iter().map(HistoryStep::total_ms).fold(1.0_f64, f64::max);
    for (idx, step) in task.steps.iter().enumerate() {
        let has_wait = step.waited_ms.is_some_and(|w| w > 0.0);
        let row_h = if has_wait { 48.0 } else { 42.0 };
        let cy = y + 11.0;

        // 1. Index
        c.draw_text(
            x,
            cy,
            &(idx + 1).to_string(),
            type_scale::MONO,
            FontWeight::Regular,
            true,
            p.ink3,
        );

        // 2. Command line + plain text (`150px` wide)
        c.draw_text_truncated(
            x + 20.0,
            y + 7.0,
            152.0,
            &step.line,
            type_scale::MONO,
            FontWeight::Regular,
            true,
            p.ink,
        );
        c.draw_text_truncated(
            x + 20.0,
            y + 22.0,
            152.0,
            &step.text,
            type_scale::CAPTION,
            FontWeight::Regular,
            false,
            p.ink3,
        );

        // 3. Checkmark / X status glyph
        let gx = x + 184.0;
        let gy = y + 18.0;
        if step.ok {
            c.draw_line(gx - 3.0, gy + 0.5, gx - 0.8, gy + 3.0, 1.6, p.canopy);
            c.draw_line(gx - 0.8, gy + 3.0, gx + 3.5, gy - 2.5, 1.6, p.canopy);
        } else {
            c.draw_line(gx - 2.6, gy - 2.6, gx + 2.6, gy + 2.6, 1.6, p.cutaway);
            c.draw_line(gx + 2.6, gy - 2.6, gx - 2.6, gy + 2.6, 1.6, p.cutaway);
        }

        // 4. Stacked 230px x 10px bar track
        let bar_x = x + 198.0;
        let bar_y = y + 13.0;
        let segments = step_bar_segments(step, max_step_ms);
        for seg in segments {
            let sr = Rect::new(bar_x + seg.x_offset, bar_y, seg.width, TIMING_BAR_HEIGHT);
            if seg.is_waited_hatch {
                c.draw_hatch_rounded(sr, 2.0, p);
            } else {
                c.fill_rounded_rect(sr, 2.0, colors[seg.clock_index]);
            }
        }
        if let Some(waited) = step.waited_ms
            && waited > 0.0
        {
            c.draw_text(
                bar_x,
                bar_y + 14.0,
                &format!("waited {:.1} s for you", waited / 1000.0),
                9.5,
                FontWeight::Medium,
                false,
                p.hold,
            );
        }

        // 5. Trailing mono total duration (`%.2f s`, right-aligned in 58px)
        let total_txt = format!("{:.2} s", step.total_ms() / 1000.0);
        let tw = measure_text(&total_txt, type_scale::MONO_STRONG, FontWeight::Semibold, true);
        c.draw_text(
            x + w - tw,
            y + 12.0,
            &total_txt,
            type_scale::MONO_STRONG,
            FontWeight::Semibold,
            true,
            p.ink,
        );

        y += row_h;
        if idx + 1 < task.steps.len() {
            c.fill_rect(x, y, w, 1.0, p.hairline);
        }
    }

    // Bottom action buttons: "Replay in Dry-run" and "Copy log"
    y += 16.0;
    let vp = layout.detail_viewport;
    let replay_btn = Rect::new(x, y, 134.0, 28.0);
    c.draw_button(replay_btn, "Replay in Dry-run", false, false, p);
    if replay_btn.bottom() > vp.y && replay_btn.y < vp.bottom() {
        let vy = replay_btn.y.max(vp.y);
        let vb = replay_btn.bottom().min(vp.bottom());
        layout.hit_regions.push(HitRegion {
            id: "history:replay_dry_run".into(),
            rect: Rect::new(replay_btn.x, vy, replay_btn.w, (vb - vy).max(0.0)),
        });
    }

    let copy_btn = Rect::new(x + 142.0, y, 88.0, 28.0);
    c.draw_button(copy_btn, "Copy log", false, false, p);
    if copy_btn.bottom() > vp.y && copy_btn.y < vp.bottom() {
        let vy = copy_btn.y.max(vp.y);
        let vb = copy_btn.bottom().min(vp.bottom());
        layout.hit_regions.push(HitRegion {
            id: "history:copy_log".into(),
            rect: Rect::new(copy_btn.x, vy, copy_btn.w, (vb - vy).max(0.0)),
        });
    }

    if state.copied_feedback {
        c.draw_text(
            x + 240.0,
            y + 8.0,
            "Copied",
            type_scale::CAPTION,
            FontWeight::Medium,
            false,
            p.landed,
        );
    }
    y + 28.0
}

/// Renders a crisp `780x520` Light or Dark PNG of the History window.
pub fn render_history_shot(theme: ThemeMode) -> Vec<u8> {
    let state = sample_history_state();
    let (img, _) = render_history_rgba(&state, theme);
    img.to_png()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_history_rgba_scaled_150_scales_buffer_and_keeps_logical_layout() {
        let state = sample_history_state();
        let ix = HistoryViewInteraction::default();
        let (img1, layout1) = render_history_rgba_interactive(&state, &ix, ThemeMode::Dark);
        let (img_hi, layout_hi) = render_history_rgba_scaled(&state, &ix, ThemeMode::Dark, 1.5);

        assert_eq!((img1.width, img1.height), (HISTORY_WINDOW_WIDTH, HISTORY_WINDOW_HEIGHT));
        assert_eq!(
            (img_hi.width, img_hi.height),
            (
                (HISTORY_WINDOW_WIDTH as f32 * 1.5).round() as u32,
                (HISTORY_WINDOW_HEIGHT as f32 * 1.5).round() as u32
            )
        );
        assert_eq!(img_hi.pixels.len(), (img_hi.width * img_hi.height * 4) as usize);
        assert_eq!(layout1.hit_regions, layout_hi.hit_regions);
        assert_eq!(layout1.sidebar_viewport, layout_hi.sidebar_viewport);
        assert_eq!(layout1.detail_viewport, layout_hi.detail_viewport);
        assert!((layout1.sidebar_content_height - layout_hi.sidebar_content_height).abs() < f32::EPSILON);
        assert!((layout1.detail_content_height - layout_hi.detail_content_height).abs() < f32::EPSILON);
    }
}
