//! Per-app notes bridge to bundled brain `notes --json` (`AppNotes.swift` & `AppNotesModel.swift`).
//!
//! Lists, adds, edits (by replacing an app's note), and removes per-app notes
//! through `<bundled-python> -I -m freefall.cli notes --json ...`.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::state::json::JsonValue;

/// Maximum per-app note length accepted in Settings > Privacy.
pub const MAX_NOTE_CHARS: usize = 200;
/// Subprocess timeout for `notes --json` commands (seconds).
pub const NOTES_TIMEOUT: Duration = Duration::from_secs(30);

/// Parsed JSON answer from `freefall.cli notes --json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotesAnswer {
    pub ok: bool,
    pub error: Option<String>,
    pub app: Option<String>,
    pub apps: BTreeMap<String, Vec<String>>,
    pub enabled: bool,
}

impl Default for NotesAnswer {
    fn default() -> Self {
        Self {
            ok: true,
            error: None,
            app: None,
            apps: BTreeMap::new(),
            enabled: true,
        }
    }
}

impl NotesAnswer {
    /// Sorted app names (case-insensitive) for display in Settings > Privacy.
    pub fn app_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.apps.keys().cloned().collect();
        names.sort_by_key(|a| a.to_ascii_lowercase());
        names
    }
}

/// Running desktop application entry used to populate the app picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunningApp {
    pub name: Option<String>,
    pub regular: bool,
}

pub struct AppNotes;

impl AppNotes {
    pub const MODULE_ARGS: &'static [&'static str] = &["-I", "-m", "freefall.cli", "notes", "--json"];

    pub fn list_arguments() -> Vec<String> {
        let mut args: Vec<String> = Self::MODULE_ARGS.iter().map(|s| (*s).to_string()).collect();
        args.push("list".into());
        args
    }

    /// Build `add -- <app> <note>` arguments (`--` prevents leading `-` injection).
    pub fn add_arguments(app: &str, note: &str) -> Vec<String> {
        let capped: String = note.trim().chars().take(MAX_NOTE_CHARS).collect();
        let mut args: Vec<String> = Self::MODULE_ARGS.iter().map(|s| (*s).to_string()).collect();
        args.extend(["add".into(), "--".into(), app.to_string(), capped]);
        args
    }

    /// Build `remove -- <app>` arguments (`--` prevents leading `-` injection).
    pub fn remove_arguments(app: &str) -> Vec<String> {
        let mut args: Vec<String> = Self::MODULE_ARGS.iter().map(|s| (*s).to_string()).collect();
        args.extend(["remove".into(), "--".into(), app.to_string()]);
        args
    }

    /// Parse the last JSON object line from `notes --json` stdout (ignoring any
    /// preceding warning lines).
    pub fn parse(output: &[u8]) -> Option<NotesAnswer> {
        let text = String::from_utf8_lossy(output);
        let line = text.lines().map(str::trim).rev().find(|l| l.starts_with('{'))?;
        let val = JsonValue::parse(line).ok()?;
        let obj = val.as_object()?;
        let ok = obj.get("ok")?.as_bool()?;
        let error = obj.get("error").and_then(JsonValue::as_str).map(String::from);
        let app = obj.get("app").and_then(JsonValue::as_str).map(String::from);
        let enabled = obj.get("enabled").and_then(JsonValue::as_bool).unwrap_or(true);
        let mut apps = BTreeMap::new();
        if let Some(map) = obj.get("apps").and_then(JsonValue::as_object) {
            for (k, v) in map {
                if let Some(arr) = v.as_array() {
                    let list: Vec<String> = arr.iter().filter_map(JsonValue::as_str).map(String::from).collect();
                    apps.insert(k.clone(), list);
                }
            }
        }
        Some(NotesAnswer {
            ok,
            error,
            app,
            apps,
            enabled,
        })
    }

    /// Running regular apps excluding Freefall itself, deduplicated case-insensitively and sorted.
    pub fn choices(running: &[RunningApp], own_name: Option<&str>) -> Vec<String> {
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        for app in running {
            if !app.regular {
                continue;
            }
            let Some(name) = app.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) else {
                continue;
            };
            if own_name.is_some_and(|own| own == name) {
                continue;
            }
            if seen.insert(name.to_ascii_lowercase()) {
                out.push(name.to_string());
            }
        }
        out.sort_by_key(|a| a.to_ascii_lowercase());
        out
    }
}

/// Injectable command executor for offline tests and bundled Python invocation.
pub trait NotesRunner: Send + Sync {
    fn run(&self, args: &[String], timeout: Duration) -> Option<Vec<u8>>;
}

/// Default runner invoking the bundled Python interpreter (`python -I -m freefall.cli notes --json ...`).
#[derive(Debug, Clone)]
pub struct BundledNotesRunner {
    pub python: PathBuf,
}

impl BundledNotesRunner {
    pub fn new(python: PathBuf) -> Self {
        Self { python }
    }

    pub fn from_exe(exe: &Path) -> Option<Self> {
        crate::brain::bundled_python(exe).map(Self::new)
    }
}

impl NotesRunner for BundledNotesRunner {
    fn run(&self, args: &[String], timeout: Duration) -> Option<Vec<u8>> {
        let mut cmd = Command::new(&self.python);
        cmd.args(args)
            .env("PYTHONUNBUFFERED", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let mut child = cmd.spawn().ok()?;
        let mut stdout = child.stdout.take()?;
        let reader = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = stdout.read_to_end(&mut buf);
            buf
        });
        let deadline = Instant::now() + timeout;
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        let _ = reader.join();
                        return None;
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = reader.join();
                    return None;
                }
            }
        }
        reader.join().ok()
    }
}

/// High-level controller bridging UI list/add/edit/remove actions to `notes --json`.
pub struct NotesBridge<R: NotesRunner> {
    runner: R,
    pub answer: NotesAnswer,
    pub last_error: Option<String>,
}

impl<R: NotesRunner> NotesBridge<R> {
    pub fn new(runner: R) -> Self {
        Self {
            runner,
            answer: NotesAnswer::default(),
            last_error: None,
        }
    }

    pub fn list(&mut self) -> bool {
        self.exec(&AppNotes::list_arguments())
    }

    pub fn add(&mut self, app: &str, note: &str) -> bool {
        self.exec(&AppNotes::add_arguments(app, note))
    }

    /// Replace all notes for `app` with `new_notes` (remove then add each).
    pub fn edit(&mut self, app: &str, new_notes: &[&str]) -> bool {
        if !self.remove(app) {
            return false;
        }
        for note in new_notes {
            if !self.add(app, note) {
                return false;
            }
        }
        true
    }

    pub fn remove(&mut self, app: &str) -> bool {
        self.exec(&AppNotes::remove_arguments(app))
    }

    fn exec(&mut self, args: &[String]) -> bool {
        let Some(out) = self.runner.run(args, NOTES_TIMEOUT) else {
            self.last_error = Some("The brain did not answer. Try again in a moment.".into());
            return false;
        };
        let Some(parsed) = AppNotes::parse(&out) else {
            self.last_error = Some("The brain did not answer. Try again in a moment.".into());
            return false;
        };
        let ok = parsed.ok;
        self.last_error = if ok { None } else { parsed.error.clone() };
        self.answer = parsed;
        ok
    }
}
