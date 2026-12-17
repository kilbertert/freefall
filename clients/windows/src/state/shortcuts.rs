//! Global shortcuts, `CompanionSettings`, `ShortcutRules`, Windows IME
//! `Ctrl+Space` clash migration, and the OS-neutral hold-to-talk state machine.
//!
//! 1:1 Rust port of macOS `Shortcuts.swift` and `Companion.swift`, adapted for
//! Windows virtual-key codes (`VK_*`) and Windows IME / `RegisterHotKey` rules.

use std::collections::{BTreeMap, BTreeSet};

use freefall_client_core::safety::EVENT_TAG;

use crate::state::json::JsonValue;

pub const VK_BACK: u16 = 0x08;
pub const VK_TAB: u16 = 0x09;
pub const VK_RETURN: u16 = 0x0D;
pub const VK_SHIFT: u16 = 0x10;
pub const VK_CONTROL: u16 = 0x11;
pub const VK_MENU: u16 = 0x12; // Alt
pub const VK_ESCAPE: u16 = 0x1B;
pub const VK_SPACE: u16 = 0x20;
pub const VK_PRIOR: u16 = 0x21; // Page Up
pub const VK_NEXT: u16 = 0x22; // Page Down
pub const VK_END: u16 = 0x23;
pub const VK_HOME: u16 = 0x24;
pub const VK_LEFT: u16 = 0x25;
pub const VK_UP: u16 = 0x26;
pub const VK_RIGHT: u16 = 0x27;
pub const VK_DOWN: u16 = 0x28;
pub const VK_DELETE: u16 = 0x2E;
pub const VK_LWIN: u16 = 0x5B;
pub const VK_RWIN: u16 = 0x5C;
pub const VK_F1: u16 = 0x70;
pub const VK_F2: u16 = 0x71;
pub const VK_F3: u16 = 0x72;
pub const VK_F4: u16 = 0x73;
pub const VK_F5: u16 = 0x74;
pub const VK_F6: u16 = 0x75;
pub const VK_F7: u16 = 0x76;
pub const VK_F8: u16 = 0x77;
pub const VK_F9: u16 = 0x78;
pub const VK_F10: u16 = 0x79;
pub const VK_F11: u16 = 0x7A;
pub const VK_F12: u16 = 0x7B;
pub const VK_F24: u16 = 0x87;
pub const VK_LSHIFT: u16 = 0xA0;
pub const VK_RSHIFT: u16 = 0xA1;
pub const VK_LCONTROL: u16 = 0xA2;
pub const VK_RCONTROL: u16 = 0xA3;
pub const VK_LMENU: u16 = 0xA4;
pub const VK_RMENU: u16 = 0xA5;

/// Win32 `RegisterHotKey` modifier flags (`MOD_*`).
pub const MOD_ALT: u32 = 0x0001;
pub const MOD_CONTROL: u32 = 0x0002;
pub const MOD_SHIFT: u32 = 0x0004;
pub const MOD_WIN: u32 = 0x0008;
pub const MOD_NOREPEAT: u32 = 0x4000;

/// Escape double-press stop window (seconds), always on.
pub const DOUBLE_ESCAPE_WINDOW_SECS: f64 = 1.0;

/// Modifier keys in canonical Windows display order (`Ctrl+Alt+Shift+Win`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Modifier {
    Control,
    Alt,
    Shift,
    Win,
}

impl Modifier {
    pub fn as_str(self) -> &'static str {
        match self {
            Modifier::Control => "control",
            Modifier::Alt => "alt",
            Modifier::Shift => "shift",
            Modifier::Win => "win",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "ctrl" | "control" | "rightcontrol" | "lcontrol" | "rcontrol" => Some(Modifier::Control),
            "alt" | "option" | "opt" | "menu" | "rightoption" | "lalt" | "ralt" => Some(Modifier::Alt),
            "shift" | "rightshift" | "lshift" | "rshift" => Some(Modifier::Shift),
            "win" | "windows" | "cmd" | "command" | "super" | "meta" | "rightcmd" | "lwin" | "rwin" => {
                Some(Modifier::Win)
            }
            _ => None,
        }
    }

    pub fn display(self) -> &'static str {
        match self {
            Modifier::Control => "Ctrl",
            Modifier::Alt => "Alt",
            Modifier::Shift => "Shift",
            Modifier::Win => "Win",
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Modifier::Control => "Control",
            Modifier::Alt => "Alt",
            Modifier::Shift => "Shift",
            Modifier::Win => "Windows",
        }
    }

    pub fn win32_flag(self) -> u32 {
        match self {
            Modifier::Control => MOD_CONTROL,
            Modifier::Alt => MOD_ALT,
            Modifier::Shift => MOD_SHIFT,
            Modifier::Win => MOD_WIN,
        }
    }

    /// Map a Windows virtual-key code (generic or side-specific) to a [`Modifier`].
    pub fn from_vk(vk: u16) -> Option<Self> {
        match vk {
            VK_CONTROL | VK_LCONTROL | VK_RCONTROL => Some(Modifier::Control),
            VK_MENU | VK_LMENU | VK_RMENU => Some(Modifier::Alt),
            VK_SHIFT | VK_LSHIFT | VK_RSHIFT => Some(Modifier::Shift),
            VK_LWIN | VK_RWIN => Some(Modifier::Win),
            _ => None,
        }
    }
}

/// A global keyboard shortcut: one Windows virtual-key code plus modifiers.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Shortcut {
    pub vk: u16,
    pub modifiers: BTreeSet<Modifier>,
}

impl Shortcut {
    pub fn new(vk: u16, modifiers: impl IntoIterator<Item = Modifier>) -> Self {
        Self {
            vk,
            modifiers: modifiers.into_iter().collect(),
        }
    }

    /// Default push-to-talk shortcut: `Ctrl+Space`.
    pub fn default_talk() -> Self {
        Self::new(VK_SPACE, [Modifier::Control])
    }

    /// Fallback push-to-talk shortcut when Windows IME / OS claims `Ctrl+Space`.
    pub fn fallback_talk() -> Self {
        Self::new(VK_SPACE, [Modifier::Control, Modifier::Shift])
    }

    /// Default Windows command box shortcut (`Ctrl+Alt+Space`, matching parity spec §6.3).
    pub fn default_open() -> Self {
        Self::new(VK_SPACE, [Modifier::Control, Modifier::Alt])
    }

    /// Alternate Windows command box shortcut (`Win+Shift+Space`, falls back to `Ctrl+Alt+Space`).
    pub fn alternate_open() -> Self {
        Self::new(VK_SPACE, [Modifier::Shift, Modifier::Win])
    }

    /// Parse combos like `"ctrl+space"`, `"ctrl+shift+space"`, `"alt+f8"`, `"f9"`.
    pub fn parse(combo: &str) -> Option<Self> {
        let mut mods = BTreeSet::new();
        let mut vk: Option<u16> = None;
        for raw in combo.split('+') {
            let part = raw.trim();
            if part.is_empty() {
                return None;
            }
            if let Some(m) = Modifier::parse(part) {
                mods.insert(m);
            } else {
                if vk.is_some() {
                    return None;
                }
                vk = parse_vk_name(part);
                vk?;
            }
        }
        Some(Self {
            vk: vk?,
            modifiers: mods,
        })
    }

    pub fn win32_modifiers(&self) -> u32 {
        self.modifiers.iter().fold(0u32, |acc, m| acc | m.win32_flag())
    }

    pub fn is_function_key(&self) -> bool {
        (VK_F1..=VK_F24).contains(&self.vk)
    }

    /// Display label (`"Ctrl+Space"`, `"Ctrl+Shift+Space"`, `"F8"`).
    pub fn display(&self) -> String {
        let mut parts: Vec<String> = self.modifiers.iter().map(|m| m.display().to_string()).collect();
        parts.push(vk_display_name(self.vk));
        parts.join("+")
    }

    /// Spoken description (`"Control and Space"`, `"Control, Shift and Space"`).
    pub fn words(&self) -> String {
        let mut parts: Vec<String> = self.modifiers.iter().map(|m| m.word().to_string()).collect();
        parts.push(vk_display_name(self.vk));
        if parts.len() == 1 {
            parts.remove(0)
        } else {
            let last = parts.pop().unwrap();
            format!("{} and {last}", parts.join(", "))
        }
    }

    pub fn to_json(&self) -> JsonValue {
        let mut m = BTreeMap::new();
        m.insert("vk".into(), JsonValue::Int(self.vk as i64));
        m.insert(
            "modifiers".into(),
            JsonValue::Array(
                self.modifiers
                    .iter()
                    .map(|md| JsonValue::String(md.as_str().into()))
                    .collect(),
            ),
        );
        JsonValue::Object(m)
    }

    pub fn from_json(v: &JsonValue) -> Option<Self> {
        if let Some(s) = v.as_str() {
            return Self::parse(s);
        }
        let obj = v.as_object()?;
        let vk = obj
            .get("vk")
            .or_else(|| obj.get("keyCode"))
            .and_then(JsonValue::as_u64)
            .and_then(|n| u16::try_from(n).ok())?;
        let mut modifiers = BTreeSet::new();
        if let Some(arr) = obj.get("modifiers").and_then(JsonValue::as_array) {
            for item in arr {
                if let Some(s) = item.as_str()
                    && let Some(m) = Modifier::parse(s)
                {
                    modifiers.insert(m);
                }
            }
        }
        Some(Self { vk, modifiers })
    }
}

fn parse_vk_name(name: &str) -> Option<u16> {
    let lower = name.trim().to_ascii_lowercase();
    match lower.as_str() {
        "space" => return Some(VK_SPACE),
        "return" | "enter" => return Some(VK_RETURN),
        "tab" => return Some(VK_TAB),
        "backspace" | "back" => return Some(VK_BACK),
        "delete" | "del" | "forwarddelete" => return Some(VK_DELETE),
        "esc" | "escape" => return Some(VK_ESCAPE),
        "home" => return Some(VK_HOME),
        "end" => return Some(VK_END),
        "pageup" | "pgup" => return Some(VK_PRIOR),
        "pagedown" | "pgdn" => return Some(VK_NEXT),
        "left" => return Some(VK_LEFT),
        "right" => return Some(VK_RIGHT),
        "up" => return Some(VK_UP),
        "down" => return Some(VK_DOWN),
        _ => {}
    }
    if let Some(rest) = lower.strip_prefix('f')
        && let Ok(n) = rest.parse::<u16>()
        && (1..=24).contains(&n)
    {
        return Some(VK_F1 + (n - 1));
    }
    if lower.len() == 1 {
        let b = lower.as_bytes()[0];
        if b.is_ascii_lowercase() {
            return Some((b - b'a' + b'A') as u16);
        }
        if b.is_ascii_digit() {
            return Some(b as u16);
        }
    }
    None
}

pub fn vk_display_name(vk: u16) -> String {
    match vk {
        VK_SPACE => "Space".into(),
        VK_RETURN => "Enter".into(),
        VK_TAB => "Tab".into(),
        VK_BACK => "Backspace".into(),
        VK_DELETE => "Delete".into(),
        VK_ESCAPE => "Esc".into(),
        VK_HOME => "Home".into(),
        VK_END => "End".into(),
        VK_PRIOR => "Page Up".into(),
        VK_NEXT => "Page Down".into(),
        VK_LEFT => "Left".into(),
        VK_RIGHT => "Right".into(),
        VK_UP => "Up".into(),
        VK_DOWN => "Down".into(),
        VK_F1..=VK_F24 => format!("F{}", vk - VK_F1 + 1),
        0x30..=0x39 | 0x41..=0x5A => (vk as u8 as char).to_string(),
        other => format!("Key 0x{other:02X}"),
    }
}

// ------------------------------------------------------------------ ShortcutRules

/// Result of checking a shortcut against safety & Windows OS conflict rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutConflict {
    pub message: String,
    pub blocking: bool,
}

pub struct ShortcutRules;

impl ShortcutRules {
    /// Reserved Windows OS & universal editing shortcuts (blocking) plus
    /// IME switching warning (`Ctrl+Space`, non-blocking).
    fn known_windows_conflict(s: &Shortcut) -> Option<(&'static str, bool)> {
        let has_ctrl = s.modifiers.contains(&Modifier::Control);
        let has_alt = s.modifiers.contains(&Modifier::Alt);
        let has_shift = s.modifiers.contains(&Modifier::Shift);
        let has_win = s.modifiers.contains(&Modifier::Win);
        let count = s.modifiers.len();

        // Single-modifier Ctrl+<letter> editing shortcuts.
        if count == 1 && has_ctrl {
            return match s.vk {
                VK_SPACE => Some((
                    "switching the IME or input method (when CJK IME or multiple layouts are enabled)",
                    false,
                )),
                0x43 => Some(("Copy", true)),
                0x56 => Some(("Paste", true)),
                0x58 => Some(("Cut", true)),
                0x5A => Some(("Undo", true)),
                0x59 => Some(("Redo", true)),
                0x41 => Some(("Select All", true)),
                0x53 => Some(("Save", true)),
                0x50 => Some(("Print", true)),
                0x4E => Some(("New", true)),
                0x4F => Some(("Open", true)),
                0x46 => Some(("Find", true)),
                0x57 => Some(("Close Window", true)),
                0x51 => Some(("Quit", true)),
                0x54 => Some(("New Tab", true)),
                _ => None,
            };
        }
        // Ctrl+Shift+Z (Redo)
        if count == 2 && has_ctrl && has_shift && s.vk == 0x5A {
            return Some(("Redo", true));
        }
        // Ctrl+Alt+Del (Secure Attention Sequence)
        if count == 2 && has_ctrl && has_alt && s.vk == VK_DELETE {
            return Some(("Windows Security", true));
        }
        // Alt+Tab, Alt+Shift+Tab, Alt+F4
        if has_alt && !has_ctrl && !has_win {
            if s.vk == VK_TAB && (count == 1 || (count == 2 && has_shift)) {
                return Some(("switching apps", true));
            }
            if count == 1 && s.vk == VK_F4 {
                return Some(("closing the active window", true));
            }
        }
        // Win+L, Win+Space, Win+Tab, Win+D, Win+E, Win+R, Win+X
        if count == 1 && has_win {
            return match s.vk {
                0x4C => Some(("Lock Screen", true)),
                VK_SPACE => Some(("switching keyboard layouts", true)),
                VK_TAB => Some(("Task View", true)),
                0x44 => Some(("Show Desktop", true)),
                0x45 => Some(("File Explorer", true)),
                0x52 => Some(("Run", true)),
                0x58 => Some(("Quick Link menu", true)),
                _ => None,
            };
        }
        None
    }

    /// Check `s` against safety rules and one optional peer shortcut (`talk` vs `stop`).
    pub fn conflict(s: &Shortcut, other: Option<&Shortcut>) -> Option<ShortcutConflict> {
        if s.vk == VK_ESCAPE {
            return Some(ShortcutConflict {
                message: "Esc is kept for stopping: Esc twice always stops everything.".into(),
                blocking: true,
            });
        }
        if other.is_some_and(|o| o == s) {
            return Some(ShortcutConflict {
                message: "Talk and stop need different shortcuts.".into(),
                blocking: true,
            });
        }
        let has_strong = s.modifiers.iter().any(|m| *m != Modifier::Shift);
        if !has_strong && !s.is_function_key() {
            return Some(ShortcutConflict {
                message: "Add Ctrl, Alt or Win so normal typing never triggers it.".into(),
                blocking: true,
            });
        }
        if let Some((name, blocking)) = Self::known_windows_conflict(s) {
            return Some(ShortcutConflict {
                message: format!("{} is used by Windows for {name}.", s.display()),
                blocking,
            });
        }
        None
    }

    pub fn allowed(s: &Shortcut, other: Option<&Shortcut>) -> bool {
        !Self::conflict(s, other).is_some_and(|c| c.blocking)
    }

    /// Check `s` against every other Freefall shortcut (`talk`, `stop`, `open`).
    pub fn conflict_against(s: &Shortcut, others: &[Shortcut]) -> Option<ShortcutConflict> {
        if s.vk != VK_ESCAPE && others.contains(s) {
            return Some(ShortcutConflict {
                message: format!(
                    "{} is already a Freefall shortcut. Each one needs its own keys.",
                    s.display()
                ),
                blocking: true,
            });
        }
        Self::conflict(s, None)
    }

    pub fn allowed_against(s: &Shortcut, others: &[Shortcut]) -> bool {
        !Self::conflict_against(s, others).is_some_and(|c| c.blocking)
    }
}

// ------------------------------------------------------------------ Windows IME / System clash detection

/// Snapshot of Windows keyboard layouts, CJK IME presence, and OS hotkey reservation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WindowsInputProbe {
    pub keyboard_layouts: usize,
    pub has_cjk_ime: bool,
    pub ctrl_space_registered_by_os: bool,
}

impl WindowsInputProbe {
    /// Primary Windows language IDs whose IMEs reserve `Ctrl+Space` for IME toggle.
    pub fn is_cjk_primary_lang(lang_id: u16) -> bool {
        let primary = lang_id & 0x03FF;
        matches!(primary, 0x04 | 0x11 | 0x12) // Chinese, Japanese, Korean
    }
}

pub struct SystemShortcuts;

impl SystemShortcuts {
    /// True when Windows IME or another registered OS hotkey claims `s`.
    pub fn holds(s: &Shortcut, probe: WindowsInputProbe) -> bool {
        if *s == Shortcut::default_talk() {
            return probe.ctrl_space_registered_by_os || probe.has_cjk_ime || probe.keyboard_layouts > 1;
        }
        false
    }

    /// Default talk shortcut for a user who never customized one.
    pub fn default_talk(probe: WindowsInputProbe) -> Shortcut {
        if Self::holds(&Shortcut::default_talk(), probe) {
            Shortcut::fallback_talk()
        } else {
            Shortcut::default_talk()
        }
    }

    /// Shown in Popover on the launch where a saved `Ctrl+Space` was auto-migrated.
    pub fn moved_note(from: &Shortcut, to: &Shortcut) -> String {
        format!(
            "Your talk shortcut is now {}. Windows uses {} for input-method switching on this PC. Change it in Settings > Shortcuts.",
            to.display(),
            from.display()
        )
    }

    /// Shown when the user explicitly selects a shortcut Windows IME also holds.
    pub fn clash_note(s: &Shortcut) -> String {
        format!(
            "{} also switches the input method on this PC. Pick another shortcut, for example {}.",
            s.display(),
            Shortcut::fallback_talk().display()
        )
    }

    /// Pick a working Open Command Box shortcut: try `preferred` (e.g., `Win+Shift+Space`),
    /// falling back to `Ctrl+Alt+Space` when Windows reserves the preferred chord.
    pub fn resolve_open_shortcut<F>(preferred: Option<Shortcut>, try_register: F) -> (Option<Shortcut>, Option<String>)
    where
        F: Fn(&Shortcut) -> bool,
    {
        let Some(pref) = preferred else {
            return (None, None);
        };
        if try_register(&pref) {
            return (Some(pref), None);
        }
        let fallback = Shortcut::default_open();
        if pref != fallback && try_register(&fallback) {
            return (Some(fallback), None);
        }
        (
            None,
            Some(format!(
                "{} is already used by another app or Windows. Pick another Open shortcut in Settings > Shortcuts.",
                pref.display()
            )),
        )
    }
}

// ------------------------------------------------------------------ CompanionSettings

/// Companion settings (`CompanionSettings` in `Companion.swift`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompanionSettings {
    pub talk: Shortcut,
    pub stop: Option<Shortcut>,
    pub open: Option<Shortcut>,
    pub microphone_uid: Option<String>,
    pub memory_enabled: bool,
    /// Set once the `Ctrl+Space` IME clash was handled on this PC so a user who
    /// explicitly picks `Ctrl+Space` afterwards keeps their choice.
    pub talk_moved_off_control_space: bool,
}

impl Default for CompanionSettings {
    fn default() -> Self {
        Self {
            talk: Shortcut::default_talk(),
            stop: None,
            open: Some(Shortcut::default_open()),
            microphone_uid: None,
            memory_enabled: true,
            talk_moved_off_control_space: false,
        }
    }
}

impl CompanionSettings {
    pub fn to_json(&self) -> JsonValue {
        let mut m = BTreeMap::new();
        m.insert("talk".into(), self.talk.to_json());
        if let Some(stop) = &self.stop {
            m.insert("stop".into(), stop.to_json());
        }
        // Always write `open` (including null when turned off) so an explicit off
        // is never reset back to default on load.
        m.insert(
            "open".into(),
            self.open.as_ref().map(Shortcut::to_json).unwrap_or(JsonValue::Null),
        );
        if let Some(uid) = &self.microphone_uid {
            m.insert("microphoneUID".into(), JsonValue::String(uid.clone()));
        }
        m.insert("memoryEnabled".into(), JsonValue::Bool(self.memory_enabled));
        m.insert(
            "talkMovedOffControlSpace".into(),
            JsonValue::Bool(self.talk_moved_off_control_space),
        );
        JsonValue::Object(m)
    }

    pub fn from_json(v: &JsonValue) -> Self {
        let Some(obj) = v.as_object() else {
            return Self::default();
        };
        let mut talk = obj
            .get("talk")
            .and_then(Shortcut::from_json)
            .unwrap_or_else(Shortcut::default_talk);
        let mut stop = obj.get("stop").and_then(Shortcut::from_json);
        let mut open = if let Some(raw_open) = obj.get("open") {
            if raw_open.is_null() {
                None
            } else {
                Shortcut::from_json(raw_open)
            }
        } else {
            Some(Shortcut::default_open())
        };
        let microphone_uid = obj
            .get("microphoneUID")
            .or_else(|| obj.get("microphone_uid"))
            .and_then(JsonValue::as_str)
            .map(String::from);
        let memory_enabled = obj
            .get("memoryEnabled")
            .or_else(|| obj.get("memory_enabled"))
            .and_then(JsonValue::as_bool)
            .unwrap_or(true);
        let talk_moved_off_control_space = obj
            .get("talkMovedOffControlSpace")
            .or_else(|| obj.get("talk_moved_off_control_space"))
            .and_then(JsonValue::as_bool)
            .unwrap_or(false);

        // Enforce ShortcutRules on loaded settings so tightened rules stay safe.
        if !ShortcutRules::allowed(&talk, None) {
            talk = Shortcut::default_talk();
        }
        if let Some(ref s) = stop
            && !ShortcutRules::allowed(s, Some(&talk))
        {
            stop = None;
        }
        if let Some(ref o) = open {
            let mut others = vec![talk.clone()];
            if let Some(ref s) = stop {
                others.push(s.clone());
            }
            if !ShortcutRules::allowed_against(o, &others) {
                open = None;
            }
        }

        Self {
            talk,
            stop,
            open,
            microphone_uid,
            memory_enabled,
            talk_moved_off_control_space,
        }
    }

    /// Load companion settings and apply the one-time `Ctrl+Space` -> `Ctrl+Shift+Space`
    /// clash migration if Windows IME/OS holds `Ctrl+Space`.
    ///
    /// Returns `(settings, moved)` where `moved` is `true` ONLY when a previously
    /// saved `Ctrl+Space` was auto-migrated (caller surfaces `talk_moved_note`).
    /// Subsequent explicit user selection of `Ctrl+Space` is respected because
    /// `talk_moved_off_control_space` is now `true`.
    pub fn load_with_migration(stored_json: Option<&JsonValue>, probe: WindowsInputProbe) -> (Self, bool) {
        let was_stored = stored_json.is_some();
        let mut s = stored_json.map(Self::from_json).unwrap_or_default();
        if !s.talk_moved_off_control_space
            && s.talk == Shortcut::default_talk()
            && SystemShortcuts::holds(&s.talk, probe)
        {
            s.talk = Shortcut::fallback_talk();
            if s.stop.as_ref() == Some(&s.talk) {
                s.stop = None;
            }
            if s.open.as_ref() == Some(&s.talk) {
                s.open = Some(Shortcut::default_open());
            }
            s.talk_moved_off_control_space = true;
            return (s, was_stored);
        }
        (s, false)
    }
}

// ------------------------------------------------------------------ Audio device resolution

/// One audio capture device (enumerating devices NEVER opens a microphone).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioInputDevice {
    pub id: u32,
    pub uid: String,
    pub name: String,
}

pub struct MicrophoneChoice;

impl MicrophoneChoice {
    pub fn resolve<'a>(uid: Option<&str>, devices: &'a [AudioInputDevice]) -> Option<&'a AudioInputDevice> {
        let uid = uid?;
        devices.iter().find(|d| d.uid == uid)
    }

    pub fn label(uid: Option<&str>, devices: &[AudioInputDevice]) -> String {
        let Some(uid) = uid else {
            return "System default".into();
        };
        Self::resolve(Some(uid), devices)
            .map(|d| d.name.clone())
            .unwrap_or_else(|| "Not connected, using the system default".into())
    }
}

// ------------------------------------------------------------------ Pure hold-to-talk & hotkey state machine

/// High-level semantic events emitted by [`HotkeyStateMachine`] and `win::hotkeys`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyEvent {
    /// Push-to-talk chord pressed (start listening / recording).
    TalkDown,
    /// Push-to-talk chord released (stop listening & send audio).
    TalkUp,
    /// Stop everything (`Esc` twice within 1.0 s, or optional `stop` shortcut).
    StopTriggered,
    /// Open Command Box (`open` shortcut).
    OpenTriggered,
}

/// Pure OS-neutral state machine translating low-level keyboard transitions into
/// [`HotkeyEvent`]s for `Talk` (hold-to-talk press/release), `Stop` (Esc twice +
/// optional custom hotkey), and `Open Command Box`.
#[derive(Debug, Clone)]
pub struct HotkeyStateMachine {
    talk: Shortcut,
    stop: Option<Shortcut>,
    open: Option<Shortcut>,
    held_modifiers: BTreeSet<Modifier>,
    talk_held: bool,
    open_held: bool,
    stop_held: bool,
    last_escape_at: Option<f64>,
}

impl HotkeyStateMachine {
    pub fn new(talk: Shortcut, stop: Option<Shortcut>, open: Option<Shortcut>) -> Self {
        Self {
            talk,
            stop,
            open,
            held_modifiers: BTreeSet::new(),
            talk_held: false,
            open_held: false,
            stop_held: false,
            last_escape_at: None,
        }
    }

    pub fn update_bindings(&mut self, talk: Shortcut, stop: Option<Shortcut>, open: Option<Shortcut>) {
        self.talk = talk;
        self.stop = stop;
        self.open = open;
    }

    pub fn is_talk_held(&self) -> bool {
        self.talk_held
    }

    /// Process one keyboard press/release event.
    ///
    /// - Events carrying `extra_info == EVENT_TAG` (Freefall's own injected keys)
    ///   are ignored so the agent can never trigger its own hotkeys.
    /// - `t_secs`: monotonic timestamp in seconds.
    pub fn on_key(&mut self, vk: u16, is_down: bool, extra_info: usize, t_secs: f64) -> Vec<HotkeyEvent> {
        if extra_info as i64 == EVENT_TAG {
            return Vec::new();
        }
        let mut events = Vec::new();

        if let Some(m) = Modifier::from_vk(vk) {
            if is_down {
                self.held_modifiers.insert(m);
            } else {
                self.held_modifiers.remove(&m);
                if self.talk_held && self.talk.modifiers.contains(&m) {
                    self.talk_held = false;
                    events.push(HotkeyEvent::TalkUp);
                }
            }
            return events;
        }

        if is_down {
            // Esc twice within 1.0s ALWAYS stops everything.
            if vk == VK_ESCAPE {
                if let Some(prev) = self.last_escape_at
                    && t_secs >= prev
                    && (t_secs - prev) <= DOUBLE_ESCAPE_WINDOW_SECS
                {
                    self.last_escape_at = None;
                    if self.talk_held {
                        self.talk_held = false;
                        events.push(HotkeyEvent::TalkUp);
                    }
                    events.push(HotkeyEvent::StopTriggered);
                } else {
                    self.last_escape_at = Some(t_secs);
                }
                return events;
            }

            // Optional secondary Stop hotkey.
            if let Some(ref stop) = self.stop
                && vk == stop.vk
                && self.held_modifiers == stop.modifiers
            {
                if !self.stop_held {
                    self.stop_held = true;
                    if self.talk_held {
                        self.talk_held = false;
                        events.push(HotkeyEvent::TalkUp);
                    }
                    events.push(HotkeyEvent::StopTriggered);
                }
                return events;
            }

            // Open Command Box hotkey.
            if let Some(ref open) = self.open
                && vk == open.vk
                && self.held_modifiers == open.modifiers
            {
                if !self.open_held {
                    self.open_held = true;
                    events.push(HotkeyEvent::OpenTriggered);
                }
                return events;
            }

            // Push-to-talk hold press.
            if vk == self.talk.vk && self.held_modifiers == self.talk.modifiers && !self.talk_held {
                self.talk_held = true;
                events.push(HotkeyEvent::TalkDown);
            }
        } else {
            if vk == self.talk.vk && self.talk_held {
                self.talk_held = false;
                events.push(HotkeyEvent::TalkUp);
            }
            if self.open.as_ref().is_some_and(|o| o.vk == vk) {
                self.open_held = false;
            }
            if self.stop.as_ref().is_some_and(|s| s.vk == vk) {
                self.stop_held = false;
            }
        }

        events
    }

    /// Handle a `WM_HOTKEY` message from `RegisterHotKey` for non-hold shortcuts.
    pub fn on_registered_hotkey(&mut self, id: i32) -> Vec<HotkeyEvent> {
        match id {
            HOTKEY_ID_OPEN => vec![HotkeyEvent::OpenTriggered],
            HOTKEY_ID_STOP => {
                let mut out = Vec::new();
                if self.talk_held {
                    self.talk_held = false;
                    out.push(HotkeyEvent::TalkUp);
                }
                out.push(HotkeyEvent::StopTriggered);
                out
            }
            _ => Vec::new(),
        }
    }

    /// Force-release any held state (e.g., on focus loss or thread shutdown).
    pub fn reset(&mut self) -> Vec<HotkeyEvent> {
        self.held_modifiers.clear();
        self.open_held = false;
        self.stop_held = false;
        self.last_escape_at = None;
        if self.talk_held {
            self.talk_held = false;
            vec![HotkeyEvent::TalkUp]
        } else {
            Vec::new()
        }
    }
}

pub const HOTKEY_ID_TALK_PROBE: i32 = 0x4646;
pub const HOTKEY_ID_OPEN: i32 = 0x4647;
pub const HOTKEY_ID_STOP: i32 = 0x4648;
