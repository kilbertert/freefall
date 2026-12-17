//! `TaskBook` & `HistoryStore`: 6-clock execution history and 200-record retention.
//!
//! 1:1 Rust port of macOS `Step`, `TaskRecord`, `TaskBook`, and `HistoryStore`
//! from `app/Sources/FreefallApp/AppState.swift`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::state::json::{
    APPLE_EPOCH_OFFSET, JsonValue, default_local_app_data_dir, format_iso8601_utc, now_epoch_secs, parse_iso8601_utc,
    uuid_v4, write_atomic_private,
};

/// Maximum finished (or prior-session) records retained in `history.json`.
pub const MAX_FINISHED_RECORDS: usize = 200;

/// Status of an individual step within a task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepStatus {
    Done,
    Active,
    Waiting,
    Todo,
    Failed,
}

impl StepStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            StepStatus::Done => "done",
            StepStatus::Active => "active",
            StepStatus::Waiting => "waiting",
            StepStatus::Todo => "todo",
            StepStatus::Failed => "failed",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s {
            "done" => StepStatus::Done,
            "active" => StepStatus::Active,
            "waiting" => StepStatus::Waiting,
            "todo" => StepStatus::Todo,
            "failed" => StepStatus::Failed,
            _ => StepStatus::Done,
        }
    }
}

/// One executed command line and its 6 UI clocks (milliseconds), for Popover & History.
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    /// Command identifier (`cmd_id`).
    pub id: String,
    pub line: String,
    /// Plain-language description (e.g., `"Typed \"Hello\""`, `"Clicked"`).
    pub text: String,
    pub status: StepStatus,
    pub ok: bool,
    pub via: String,
    /// `obs` clock (ms).
    pub see: Option<f64>,
    /// `net` clock (ms).
    pub send: Option<f64>,
    /// `inf` clock (ms).
    pub think: Option<f64>,
    /// `disp` clock (ms).
    pub act: Option<f64>,
    /// `app` clock (ms).
    pub app: Option<f64>,
    /// `fb` clock (ms).
    pub check: Option<f64>,
    /// Time paused waiting on the confirm pill (inside Act), in ms.
    pub waited_ms: Option<f64>,
}

impl Step {
    pub fn new(id: impl Into<String>, line: impl Into<String>, ok: bool, via: impl Into<String>) -> Self {
        let line = line.into();
        let text = Self::words_for_line(&line);
        Self {
            id: id.into(),
            line,
            text,
            status: if ok { StepStatus::Done } else { StepStatus::Failed },
            ok,
            via: via.into(),
            see: None,
            send: None,
            think: None,
            act: None,
            app: None,
            check: None,
            waited_ms: None,
        }
    }

    /// Total duration across the 6 UI clocks (ms). (`waited_ms` sits inside `act`.)
    pub fn total_ms(&self) -> f64 {
        [self.see, self.send, self.think, self.act, self.app, self.check]
            .into_iter()
            .flatten()
            .sum()
    }

    /// Plain words for a command line (`"click 712 116"` -> `"Clicked"`).
    pub fn words_for_line(line: &str) -> String {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return String::new();
        }
        let mut parts = trimmed.splitn(2, char::is_whitespace);
        let verb = parts.next().unwrap_or("");
        let rest = parts.next().unwrap_or("").trim();
        match verb {
            "type" => {
                if let Some(quoted) = extract_quoted(rest) {
                    format!("Typed \"{quoted}\"")
                } else if rest.starts_with('#') {
                    let after_id = rest
                        .split_once(char::is_whitespace)
                        .map(|(_, r)| r.trim())
                        .unwrap_or("");
                    if let Some(quoted) = extract_quoted(after_id) {
                        format!("Typed \"{quoted}\"")
                    } else {
                        format!("Typed \"{after_id}\"")
                    }
                } else {
                    format!("Typed \"{rest}\"")
                }
            }
            "click" | "right_click" | "right-click" => "Clicked".into(),
            "double" | "double_click" | "double-click" => "Double-clicked".into(),
            "press" => {
                if rest.starts_with('#') {
                    "Pressed".into()
                } else if !rest.is_empty() {
                    let keys: Vec<&str> = rest.split_whitespace().collect();
                    format!("Pressed {}", keys.join("+"))
                } else {
                    "Pressed".into()
                }
            }
            "focus" => "Focused".into(),
            "scroll" => "Scrolled".into(),
            "drag" => "Dragged".into(),
            "move" => "Moved".into(),
            "wait" => {
                let ms = rest.split_whitespace().next().unwrap_or(rest);
                format!("Waited {ms} ms")
            }
            "say" => {
                let msg = extract_quoted(rest).unwrap_or(rest);
                format!("Said \"{msg}\"")
            }
            "done" => {
                let msg = extract_quoted(rest).unwrap_or(rest);
                if msg.is_empty() { "Done".into() } else { msg.to_string() }
            }
            "inspect" => "Looked closer".into(),
            "open" => {
                let name = extract_quoted(rest).unwrap_or(rest);
                format!("Opened {name}")
            }
            "point" => {
                if let Some(label) = extract_quoted(rest)
                    && !label.is_empty()
                {
                    return format!("Pointed at \"{label}\"");
                }
                "Pointed".into()
            }
            "draw" | "ink" => "Drew on screen".into(),
            "clear" => "Cleared the drawings".into(),
            "copy" => "Copied to clipboard".into(),
            _ => trimmed.to_string(),
        }
    }

    pub fn to_json(&self) -> JsonValue {
        let mut m = BTreeMap::new();
        m.insert("id".into(), JsonValue::String(self.id.clone()));
        m.insert("line".into(), JsonValue::String(self.line.clone()));
        m.insert("text".into(), JsonValue::String(self.text.clone()));
        m.insert("status".into(), JsonValue::String(self.status.as_str().into()));
        m.insert("ok".into(), JsonValue::Bool(self.ok));
        m.insert("via".into(), JsonValue::String(self.via.clone()));
        if let Some(v) = self.see {
            m.insert("see".into(), JsonValue::Float(v));
        }
        if let Some(v) = self.send {
            m.insert("send".into(), JsonValue::Float(v));
        }
        if let Some(v) = self.think {
            m.insert("think".into(), JsonValue::Float(v));
        }
        if let Some(v) = self.act {
            m.insert("act".into(), JsonValue::Float(v));
        }
        if let Some(v) = self.app {
            m.insert("app".into(), JsonValue::Float(v));
        }
        if let Some(v) = self.check {
            m.insert("check".into(), JsonValue::Float(v));
        }
        if let Some(v) = self.waited_ms {
            m.insert("waitedMs".into(), JsonValue::Float(v));
        }
        JsonValue::Object(m)
    }

    pub fn from_json(v: &JsonValue) -> Option<Self> {
        let obj = v.as_object()?;
        let id = obj.get("id")?.as_str()?.to_string();
        let line = obj.get("line").and_then(JsonValue::as_str).unwrap_or("").to_string();
        let text = obj
            .get("text")
            .and_then(JsonValue::as_str)
            .map(String::from)
            .unwrap_or_else(|| Self::words_for_line(&line));
        let status = obj
            .get("status")
            .and_then(JsonValue::as_str)
            .map(StepStatus::parse)
            .unwrap_or(StepStatus::Done);
        let ok = obj
            .get("ok")
            .and_then(JsonValue::as_bool)
            .unwrap_or(status != StepStatus::Failed);
        let via = obj.get("via").and_then(JsonValue::as_str).unwrap_or("").to_string();
        let waited_ms = obj
            .get("waitedMs")
            .or_else(|| obj.get("waited_ms"))
            .and_then(JsonValue::as_f64);
        Some(Self {
            id,
            line,
            text,
            status,
            ok,
            via,
            see: obj.get("see").and_then(JsonValue::as_f64),
            send: obj.get("send").and_then(JsonValue::as_f64),
            think: obj.get("think").and_then(JsonValue::as_f64),
            act: obj.get("act").and_then(JsonValue::as_f64),
            app: obj.get("app").and_then(JsonValue::as_f64),
            check: obj.get("check").and_then(JsonValue::as_f64),
            waited_ms,
        })
    }
}

fn extract_quoted(s: &str) -> Option<&str> {
    let start = s.find('"')?;
    let rest = &s[start + 1..];
    let end = rest.rfind('"')?;
    Some(&rest[..end])
}

/// Incoming `task.updated` brain event fields consumed by [`TaskBook`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskUpdateInput {
    pub task_id: String,
    pub state: String,
    pub title: String,
    pub notes: Option<Vec<String>>,
    /// `"user"` or `"model"` (absent in older brains -> treated as user).
    pub origin: Option<String>,
}

impl TaskUpdateInput {
    pub fn new(task_id: impl Into<String>, state: impl Into<String>, title: impl Into<String>) -> Self {
        Self {
            task_id: task_id.into(),
            state: state.into(),
            title: title.into(),
            notes: None,
            origin: None,
        }
    }

    /// True unless the brain explicitly marked the task as model-originated.
    pub fn started_by_user(&self) -> bool {
        self.origin.as_deref() != Some("model")
    }
}

/// Incoming `clock.report` brain event fields (milliseconds).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ClockReportInput {
    pub cmd_id: String,
    pub obs: Option<f64>,
    pub net: Option<f64>,
    pub inf: Option<f64>,
    pub line: Option<f64>,
    pub disp: Option<f64>,
    pub app: Option<f64>,
    pub fb: Option<f64>,
}

/// One recorded task run in history.
#[derive(Debug, Clone, PartialEq)]
pub struct TaskRecord {
    /// UUID assigned when first seen. Older history.json records kept the raw
    /// brain task id here; they still load cleanly.
    pub id: String,
    /// `"<brain session>/<task id>"`: unique across restarts. `None` in legacy records.
    pub run: Option<String>,
    pub title: String,
    /// `"active"` | `"queued"` | `"done"` | `"stopped"`.
    pub state: String,
    /// Unix epoch seconds.
    pub started: f64,
    /// Unix epoch seconds when finished (`done` or `stopped`).
    pub ended: Option<f64>,
    pub mode: String,
    pub notes: Vec<String>,
    pub steps: Vec<Step>,
}

impl TaskRecord {
    pub fn duration(&self, now_epoch_s: f64) -> f64 {
        (self.ended.unwrap_or(now_epoch_s) - self.started).max(0.0)
    }

    pub fn landed(&self) -> bool {
        self.state == "done"
    }

    pub fn total_waited_ms(&self) -> f64 {
        self.steps.iter().filter_map(|s| s.waited_ms).sum()
    }

    /// Tab-separated log (`line\t%.2f s`) matching HistoryView's "Copy log".
    pub fn copy_log_tsv(&self) -> String {
        self.steps
            .iter()
            .map(|s| format!("{}\t{:.2} s", s.line, s.total_ms() / 1000.0))
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn to_json(&self) -> JsonValue {
        let mut m = BTreeMap::new();
        m.insert("id".into(), JsonValue::String(self.id.clone()));
        if let Some(r) = &self.run {
            m.insert("run".into(), JsonValue::String(r.clone()));
        }
        m.insert("title".into(), JsonValue::String(self.title.clone()));
        m.insert("state".into(), JsonValue::String(self.state.clone()));
        m.insert("started".into(), JsonValue::String(format_iso8601_utc(self.started)));
        if let Some(ended) = self.ended {
            m.insert("ended".into(), JsonValue::String(format_iso8601_utc(ended)));
        }
        m.insert("mode".into(), JsonValue::String(self.mode.clone()));
        m.insert(
            "notes".into(),
            JsonValue::Array(self.notes.iter().cloned().map(JsonValue::String).collect()),
        );
        m.insert(
            "steps".into(),
            JsonValue::Array(self.steps.iter().map(Step::to_json).collect()),
        );
        JsonValue::Object(m)
    }

    /// Graceful loader: accepts ISO-8601 strings, Unix epoch numbers, or legacy
    /// macOS Swift `Date` numbers (seconds since 2001-01-01), plus optional `run`,
    /// `notes`, and `steps`.
    pub fn from_json(v: &JsonValue) -> Option<Self> {
        let obj = v.as_object()?;
        let id = obj.get("id")?.as_str()?.to_string();
        let run = obj.get("run").and_then(JsonValue::as_str).map(String::from);
        let title = obj.get("title")?.as_str()?.to_string();
        let state = obj.get("state")?.as_str()?.to_string();
        let started = obj.get("started").and_then(parse_timestamp).unwrap_or(0.0);
        let ended = obj.get("ended").and_then(parse_timestamp);
        let mode = obj
            .get("mode")
            .and_then(JsonValue::as_str)
            .unwrap_or("background")
            .to_string();
        let notes = obj
            .get("notes")
            .and_then(JsonValue::as_array)
            .map(|arr| arr.iter().filter_map(JsonValue::as_str).map(String::from).collect())
            .unwrap_or_default();
        let steps = obj
            .get("steps")
            .and_then(JsonValue::as_array)
            .map(|arr| arr.iter().filter_map(Step::from_json).collect())
            .unwrap_or_default();
        Some(Self {
            id,
            run,
            title,
            state,
            started,
            ended,
            mode,
            notes,
            steps,
        })
    }
}

fn parse_timestamp(v: &JsonValue) -> Option<f64> {
    if let Some(s) = v.as_str() {
        return parse_iso8601_utc(s);
    }
    let n = v.as_f64()?;
    if !n.is_finite() {
        return None;
    }
    // Swift's default JSONEncoder encodes Date as seconds since 2001-01-01 (~7.9e8
    // in 2026), whereas Unix timestamps for 2020+ are >= 1.57e9. Detect Apple
    // reference dates in [5e8, 1.4e9) and convert them to Unix epoch cleanly.
    if (500_000_000.0..1_400_000_000.0).contains(&n) {
        Some(n + APPLE_EPOCH_OFFSET)
    } else {
        Some(n)
    }
}

/// History bookkeeping: brain events land on the record of their own run.
pub struct TaskBook;

impl TaskBook {
    pub fn run_key(session: Option<&str>, task_id: &str) -> String {
        format!("{}/{task_id}", session.unwrap_or(""))
    }

    /// Apply a `task.updated` event. A task first seen gets a new UUID record
    /// inserted at index 0 even when an older session had the same numeric task id.
    pub fn update(
        t: &TaskUpdateInput,
        session: Option<&str>,
        mode: &str,
        tasks: &mut Vec<TaskRecord>,
        now_epoch_s: f64,
    ) {
        let key = Self::run_key(session, &t.task_id);
        let finished = t.state == "done" || t.state == "stopped";
        if let Some(rec) = tasks.iter_mut().find(|r| r.run.as_deref() == Some(key.as_str())) {
            rec.state = t.state.clone();
            rec.title = t.title.clone();
            if let Some(notes) = &t.notes {
                rec.notes = notes.clone();
            }
            if finished {
                rec.ended.get_or_insert(now_epoch_s);
            }
        } else {
            tasks.insert(
                0,
                TaskRecord {
                    id: uuid_v4(),
                    run: Some(key),
                    title: t.title.clone(),
                    state: t.state.clone(),
                    started: now_epoch_s,
                    ended: finished.then_some(now_epoch_s),
                    mode: mode.to_string(),
                    notes: t.notes.clone().unwrap_or_default(),
                    steps: Vec::new(),
                },
            );
        }
        let retained = Self::retaining_history(std::mem::take(tasks), session);
        *tasks = retained;
    }

    /// Keep the newest 200 finished records AND all `active`/`queued` runs of the
    /// current session. An unfinished record from an earlier session (where the app
    /// or brain quit mid-task) counts toward the 200 cap like a finished one so
    /// stale runs never accumulate forever.
    pub fn retaining_history(tasks: Vec<TaskRecord>, session: Option<&str>) -> Vec<TaskRecord> {
        let prefix = Self::run_key(session, "");
        let mut kept = 0usize;
        tasks
            .into_iter()
            .filter(|task| {
                let current_unfinished = (task.state == "active" || task.state == "queued")
                    && task.run.as_deref().is_some_and(|r| r.starts_with(&prefix));
                if current_unfinished {
                    return true;
                }
                kept += 1;
                kept <= MAX_FINISHED_RECORDS
            })
            .collect()
    }

    /// Index of the active task in the current session (never a stale history record).
    pub fn active_index(session: Option<&str>, tasks: &[TaskRecord]) -> Option<usize> {
        let prefix = Self::run_key(session, "");
        tasks
            .iter()
            .position(|t| t.state == "active" && t.run.as_deref().is_some_and(|r| r.starts_with(&prefix)))
    }

    /// Record a completed command as a step of the current session's active task.
    pub fn record_step(step: Step, session: Option<&str>, tasks: &mut [TaskRecord]) {
        let Some(i) = Self::active_index(session, tasks) else {
            return;
        };
        if let Some(existing) = tasks[i].steps.iter_mut().find(|s| s.id == step.id) {
            *existing = step;
        } else {
            tasks[i].steps.push(step);
        }
    }

    /// Locate `(task_idx, step_idx)` for `cmd_id` inside the current session only.
    pub fn step_index(cmd_id: &str, session: Option<&str>, tasks: &[TaskRecord]) -> Option<(usize, usize)> {
        let prefix = Self::run_key(session, "");
        for (i, task) in tasks.iter().enumerate() {
            if !task.run.as_deref().is_some_and(|r| r.starts_with(&prefix)) {
                continue;
            }
            if let Some(j) = task.steps.iter().position(|s| s.id == cmd_id) {
                return Some((i, j));
            }
        }
        None
    }

    /// Apply a `clock.report` onto its matching step in the current session.
    /// Plots the 6 UI clocks (`obs->see`, `net->send`, `inf->think`, `disp->act`,
    /// `app->app`, `fb->check`), omitting `line`.
    pub fn apply_clock(report: &ClockReportInput, session: Option<&str>, tasks: &mut [TaskRecord]) -> bool {
        let Some((i, j)) = Self::step_index(&report.cmd_id, session, tasks) else {
            return false;
        };
        let step = &mut tasks[i].steps[j];
        step.see = report.obs;
        step.send = report.net;
        step.think = report.inf;
        step.act = report.disp;
        step.app = report.app;
        step.check = report.fb;
        true
    }
}

/// Persistent `history.json` storage under `%LOCALAPPDATA%\Freefall\history.json`.
#[derive(Debug, Clone)]
pub struct HistoryStore {
    pub path: PathBuf,
    /// Disabled during `--self-test` so dry runs never touch user history.
    pub enabled: bool,
}

impl Default for HistoryStore {
    fn default() -> Self {
        Self {
            path: Self::default_path(),
            enabled: true,
        }
    }
}

impl HistoryStore {
    pub fn new(path: PathBuf) -> Self {
        Self { path, enabled: true }
    }

    pub fn disabled() -> Self {
        Self {
            path: Self::default_path(),
            enabled: false,
        }
    }

    pub fn default_path() -> PathBuf {
        default_local_app_data_dir().join("history.json")
    }

    /// Load history gracefully: missing or corrupt files return an empty list;
    /// individual malformed entries are skipped without losing valid records.
    pub fn load(&self) -> Vec<TaskRecord> {
        if !self.enabled {
            return Vec::new();
        }
        Self::load_from(&self.path)
    }

    pub fn load_from(path: &Path) -> Vec<TaskRecord> {
        let Ok(text) = fs::read_to_string(path) else {
            return Vec::new();
        };
        Self::parse_json(&text)
    }

    pub fn parse_json(text: &str) -> Vec<TaskRecord> {
        let Ok(val) = JsonValue::parse(text) else {
            return Vec::new();
        };
        let Some(arr) = val.as_array() else {
            return Vec::new();
        };
        arr.iter().filter_map(TaskRecord::from_json).collect()
    }

    pub fn save(&self, tasks: &[TaskRecord], session: Option<&str>) -> Result<(), String> {
        if !self.enabled {
            return Ok(());
        }
        Self::save_to(&self.path, tasks, session)
    }

    pub fn save_to(path: &Path, tasks: &[TaskRecord], session: Option<&str>) -> Result<(), String> {
        let retained = TaskBook::retaining_history(tasks.to_vec(), session);
        let arr = JsonValue::Array(retained.iter().map(TaskRecord::to_json).collect());
        let text = arr.to_pretty_string();
        write_atomic_private(path, text.as_bytes())
    }

    pub fn now_epoch_secs() -> f64 {
        now_epoch_secs()
    }
}
