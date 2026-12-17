//! Local task & preference memory (`MemoryStore`, `MemoryPolicy`) and
//! `AnswerText` sanitization (`Memory.swift` & `Companion.swift` 1:1 port).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::state::json::{
    JsonValue, default_user_freefall_dir, format_iso8601_utc, parse_iso8601_utc, write_atomic_private,
};
use crate::state::task_book::TaskUpdateInput;

/// Wire limit for `memory.set` in Unicode scalars (`MAX_MEMORY_CHARS`).
pub const WIRE_MEMORY_CHARS: usize = 2_000;
/// Wire limit for `answer.insert` and `type` in Unicode scalars (`MAX_TYPE_CHARS`).
pub const WIRE_TYPE_CHARS: usize = 2_000;

pub const MAX_MEMORY_TASKS: usize = 12;
pub const MAX_MEMORY_PREFERENCES: usize = 12;
pub const MAX_MEMORY_ENTRY_CHARS: usize = 200;
pub const MAX_MEMORY_CONTEXT_CHARS: usize = 1_500;

#[derive(Debug, Clone, PartialEq)]
pub struct MemoryEntry {
    pub text: String,
    /// Unix epoch seconds.
    pub at: f64,
}

impl MemoryEntry {
    pub fn to_json(&self) -> JsonValue {
        let mut m = BTreeMap::new();
        m.insert("text".into(), JsonValue::String(self.text.clone()));
        m.insert("at".into(), JsonValue::String(format_iso8601_utc(self.at)));
        JsonValue::Object(m)
    }

    pub fn from_json(v: &JsonValue) -> Option<Self> {
        let obj = v.as_object()?;
        let text = obj.get("text")?.as_str()?.to_string();
        let at = obj
            .get("at")
            .and_then(|v| v.as_str().and_then(parse_iso8601_utc).or_else(|| v.as_f64()))
            .unwrap_or(0.0);
        Some(Self { text, at })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MemoryContents {
    pub version: i64,
    pub tasks: Vec<MemoryEntry>,
    pub preferences: Vec<MemoryEntry>,
}

impl Default for MemoryContents {
    fn default() -> Self {
        Self {
            version: 1,
            tasks: Vec::new(),
            preferences: Vec::new(),
        }
    }
}

impl MemoryContents {
    pub fn is_empty(&self) -> bool {
        self.tasks.is_empty() && self.preferences.is_empty()
    }

    pub fn to_json(&self) -> JsonValue {
        let mut m = BTreeMap::new();
        m.insert("version".into(), JsonValue::Int(self.version));
        m.insert(
            "tasks".into(),
            JsonValue::Array(self.tasks.iter().map(MemoryEntry::to_json).collect()),
        );
        m.insert(
            "preferences".into(),
            JsonValue::Array(self.preferences.iter().map(MemoryEntry::to_json).collect()),
        );
        JsonValue::Object(m)
    }

    pub fn from_json(v: &JsonValue) -> Option<Self> {
        let obj = v.as_object()?;
        let version = obj.get("version").and_then(JsonValue::as_i64).unwrap_or(1);
        let tasks = obj
            .get("tasks")
            .and_then(JsonValue::as_array)
            .map(|a| a.iter().filter_map(MemoryEntry::from_json).collect())
            .unwrap_or_default();
        let preferences = obj
            .get("preferences")
            .and_then(JsonValue::as_array)
            .map(|a| a.iter().filter_map(MemoryEntry::from_json).collect())
            .unwrap_or_default();
        Some(Self {
            version,
            tasks,
            preferences,
        })
    }
}

/// Persistent local memory (`~/.freefall/memory.json`).
#[derive(Debug, Clone)]
pub struct MemoryStore {
    pub directory: PathBuf,
    pub contents: MemoryContents,
}

impl Default for MemoryStore {
    fn default() -> Self {
        Self::new(default_user_freefall_dir())
    }
}

impl MemoryStore {
    pub fn new(directory: PathBuf) -> Self {
        let mut store = Self {
            directory,
            contents: MemoryContents::default(),
        };
        store.contents = store.load();
        store
    }

    pub fn file_path(&self) -> PathBuf {
        self.directory.join("memory.json")
    }

    pub fn load(&self) -> MemoryContents {
        let Ok(text) = fs::read_to_string(self.file_path()) else {
            return MemoryContents::default();
        };
        let Ok(val) = JsonValue::parse(&text) else {
            return MemoryContents::default();
        };
        MemoryContents::from_json(&val).unwrap_or_default()
    }

    /// Record a user-requested task and any stated preference inside it.
    /// Drops anything containing secret keywords or long token-like words.
    pub fn record(&mut self, task: &str, now_epoch_s: f64) {
        let Some(cleaned) = Self::clean(task) else {
            return;
        };
        self.contents.tasks.retain(|e| !e.text.eq_ignore_ascii_case(&cleaned));
        self.contents.tasks.insert(
            0,
            MemoryEntry {
                text: cleaned,
                at: now_epoch_s,
            },
        );
        self.contents.tasks.truncate(MAX_MEMORY_TASKS);

        if let Some(pref) = Self::stated_preference(task).and_then(|p| Self::clean(&p)) {
            self.contents
                .preferences
                .retain(|e| !e.text.eq_ignore_ascii_case(&pref));
            self.contents.preferences.insert(
                0,
                MemoryEntry {
                    text: pref,
                    at: now_epoch_s,
                },
            );
            self.contents.preferences.truncate(MAX_MEMORY_PREFERENCES);
        }
        let _ = self.save();
    }

    pub fn clear(&mut self) -> Result<(), String> {
        self.contents = MemoryContents::default();
        let path = self.file_path();
        if path.exists() {
            fs::remove_file(&path).map_err(|e| format!("cannot remove {}: {e}", path.display()))?;
        }
        Ok(())
    }

    pub fn save(&self) -> Result<(), String> {
        ensure_private_folder(&self.directory)?;
        let text = self.contents.to_json().to_pretty_string();
        write_atomic_private(&self.file_path(), text.as_bytes())
    }

    pub fn context(&self) -> String {
        Self::format_context(&self.contents)
    }

    pub fn format_context(c: &MemoryContents) -> String {
        if c.is_empty() {
            return String::new();
        }
        let mut lines = Vec::new();
        if !c.preferences.is_empty() {
            let joined: Vec<&str> = c.preferences.iter().map(|e| e.text.as_str()).collect();
            lines.push(format!("Stated preferences: {}", joined.join(" | ")));
        }
        if !c.tasks.is_empty() {
            let joined: Vec<&str> = c.tasks.iter().map(|e| e.text.as_str()).collect();
            lines.push(format!("Recent tasks (newest first): {}", joined.join(" | ")));
        }
        prefix_scalars(&lines.join("\n"), MAX_MEMORY_CONTEXT_CHARS)
    }

    /// Extract a stated preference ("Remember that I use Chrome", "I prefer dark mode").
    pub fn stated_preference(text: &str) -> Option<String> {
        let t = text.trim();
        let lower = t.to_ascii_lowercase();
        for p in ["remember that ", "remember: ", "remember "] {
            if lower.starts_with(p) {
                return Some(t[p.len()..].to_string());
            }
        }
        for p in [
            "i prefer ",
            "i always ",
            "i never ",
            "i like ",
            "i use ",
            "call me ",
            "always ",
            "never ",
            "my name is ",
        ] {
            if lower.starts_with(p) {
                return Some(t.to_string());
            }
        }
        None
    }

    pub fn clean(text: &str) -> Option<String> {
        let lower = text.to_ascii_lowercase();
        if ["password", "passcode", "api key", "secret", "token"]
            .iter()
            .any(|bad| lower.contains(bad))
        {
            return None;
        }
        let words: Vec<&str> = text.split_whitespace().filter(|w| !Self::looks_secret(w)).collect();
        let joined = words.join(" ");
        if joined.is_empty() {
            return None;
        }
        Some(prefix_scalars(&joined, MAX_MEMORY_ENTRY_CHARS))
    }

    pub fn looks_secret(word: &str) -> bool {
        let core = word.trim_matches(|c: char| c.is_ascii_punctuation());
        if core.chars().count() < 20 {
            return false;
        }
        let all_allowed = core
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/' | '+' | '='));
        if !all_allowed {
            return false;
        }
        core.chars().any(|c| c.is_ascii_digit()) && core.chars().any(|c| c.is_ascii_alphabetic())
    }
}

fn ensure_private_folder(dir: &Path) -> Result<(), String> {
    crate::state::json::create_private_dir(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let meta = fs::metadata(dir).map_err(|e| format!("cannot stat {}: {e}", dir.display()))?;
        let mode = meta.permissions().mode();
        if mode & 0o022 != 0 {
            return Err("memory folder is writable by other users".into());
        }
    }
    Ok(())
}

/// Only user-initiated active tasks outside first-run dry-run go into memory.
pub struct MemoryPolicy;

impl MemoryPolicy {
    pub fn remembers(t: &TaskUpdateInput, memory_on: bool, first_run: bool) -> bool {
        memory_on && !first_run && t.started_by_user() && t.state == "active"
    }
}

/// Cap a string to at most `n` Unicode scalars (matching Python code points).
pub fn prefix_scalars(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        s.chars().take(n).collect()
    }
}

/// Sanitize spoken/written answers before `answer.insert` (`AnswerText` in `Companion.swift`).
pub struct AnswerText;

impl AnswerText {
    /// Collapse whitespace/newlines to a single space, strip Unicode control (`Cc`)
    /// and format (`Cf`, e.g., bidi overrides / zero-width marks) scalars, and cap
    /// at [`WIRE_TYPE_CHARS`] Unicode scalars.
    pub fn for_insert(text: &str) -> Option<String> {
        let mut words = Vec::new();
        for raw in text.split_whitespace() {
            let cleaned: String = raw
                .chars()
                .filter(|&c| !c.is_control() && !is_unicode_format_char(c))
                .collect();
            if !cleaned.is_empty() {
                words.push(cleaned);
            }
        }
        let joined = words.join(" ");
        if joined.is_empty() {
            return None;
        }
        Some(prefix_scalars(&joined, WIRE_TYPE_CHARS))
    }

    pub fn type_line(text: &str) -> Option<String> {
        let t = Self::for_insert(text)?;
        let escaped = t.replace('\\', "\\\\").replace('"', "\\\"");
        Some(format!("type \"{escaped}\""))
    }
}

/// Common Unicode `Cf` (Format) characters (zero-width marks, bidi overrides/isolates, BOM).
fn is_unicode_format_char(c: char) -> bool {
    matches!(
        c as u32,
        0x00AD
            | 0x061C
            | 0x180E
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x206F
            | 0xFEFF
            | 0xFFF9..=0xFFFB
    )
}
