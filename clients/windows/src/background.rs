//! Background mode for raw lines (click X Y, type, press): window messages
//! posted to the bound target only, pure. The user's pointer never moves and
//! nothing goes to the foreground app: each message is posted to a window
//! the real backend has checked belongs to the target instance (the window
//! under the point for mouse messages, the target's focused window for keys).
//!
//! Element lines (press #N, type #N, focus #N) do not come here: they go
//! through UI Automation patterns ([`crate::uia`]), which is the preferred
//! path. Posted messages do not change the keyboard state, so shortcuts with
//! modifiers (ctrl+s) are refused here: they need drive mode.

use std::collections::{BTreeMap, HashSet};

use freefall_client_core::lines::Button;
use freefall_client_core::plan::PlannedEvent;
use freefall_client_core::privacy::TargetBinding;

use crate::keys::{self, Vk};

pub const EM_GETSEL: u32 = 0x00B0;
pub const EM_SETSEL: u32 = 0x00B1;
pub const WM_KEYDOWN: u32 = 0x0100;
pub const WM_KEYUP: u32 = 0x0101;
pub const WM_CHAR: u32 = 0x0102;
pub const WM_LBUTTONDOWN: u32 = 0x0201;
pub const WM_LBUTTONUP: u32 = 0x0202;
pub const WM_RBUTTONDOWN: u32 = 0x0204;
pub const WM_RBUTTONUP: u32 = 0x0205;
pub const WM_MBUTTONDOWN: u32 = 0x0207;
pub const WM_MBUTTONUP: u32 = 0x0208;
pub const WM_MOUSEWHEEL: u32 = 0x020A;
pub const WM_MOUSEHWHEEL: u32 = 0x020E;
pub const MK_LBUTTON: usize = 0x0001;
pub const MK_RBUTTON: usize = 0x0002;
pub const MK_MBUTTON: usize = 0x0010;

/// One message to post. Mouse messages carry the global point; the backend
/// finds the window under it, checks its owner and converts to client
/// coordinates (wheel messages keep screen coordinates, as Windows does).
#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    Mouse { msg: u32, x: f64, y: f64, wparam: usize },
    Wheel { msg: u32, x: f64, y: f64, delta: i16 },
    Key { msg: u32, vk: u16 },
    Char { unit: u16 },
    Sleep { ms: u64 },
}

fn button_msgs(b: Button) -> (u32, u32, usize) {
    match b {
        Button::Left => (WM_LBUTTONDOWN, WM_LBUTTONUP, MK_LBUTTON),
        Button::Right => (WM_RBUTTONDOWN, WM_RBUTTONUP, MK_RBUTTON),
        Button::Middle => (WM_MBUTTONDOWN, WM_MBUTTONUP, MK_MBUTTON),
    }
}

const MODIFIER_NAMES: [&str; 12] = [
    "cmd",
    "win",
    "rightcmd",
    "shift",
    "rightshift",
    "control",
    "ctrl",
    "rightcontrol",
    "option",
    "alt",
    "rightoption",
    "fn",
];

/// The messages for planned events. Mouse events need a point first (every
/// planned click starts with a move); modifier keys are refused.
pub fn messages(events: &[PlannedEvent]) -> Result<Vec<Msg>, String> {
    let mut out = Vec::new();
    let mut at: Option<(f64, f64)> = None;
    let mut buttons = 0usize;
    for e in events {
        match e {
            PlannedEvent::MouseMove { x, y } => at = Some((*x, *y)),
            PlannedEvent::MouseDown { button } | PlannedEvent::MouseUp { button } => {
                let (x, y) = at.ok_or("bad_command: no point for the click")?;
                let (down, up, mk) = button_msgs(*button);
                let msg = if matches!(e, PlannedEvent::MouseDown { .. }) {
                    buttons |= mk;
                    down
                } else {
                    buttons &= !mk;
                    up
                };
                out.push(Msg::Mouse {
                    msg,
                    x,
                    y,
                    wparam: buttons,
                });
            }
            PlannedEvent::Scroll { dx, dy } => {
                let (x, y) = at.ok_or("bad_command: no point for the scroll")?;
                // Same units and signs as drive mode's SendInput records (keys::records).
                let (Some(up), Some(left)) = (keys::wheel_units(*dy), keys::wheel_units(*dx)) else {
                    return Err("scroll distance exceeds the Windows wheel range".into());
                };
                // i16::MIN has no positive twin: refused like any distance out of range.
                let right = left
                    .checked_neg()
                    .ok_or("scroll distance exceeds the Windows wheel range")?;
                for (msg, delta) in [(WM_MOUSEWHEEL, up), (WM_MOUSEHWHEEL, right)] {
                    if delta != 0 {
                        out.push(Msg::Wheel { msg, x, y, delta });
                    }
                }
            }
            PlannedEvent::KeyDown { key } | PlannedEvent::KeyUp { key } => {
                if MODIFIER_NAMES.contains(&key.to_ascii_lowercase().as_str()) {
                    return Err("bad_command: shortcuts with modifiers need drive mode on Windows".into());
                }
                let vk = match keys::virtual_key(key)? {
                    Vk::Code(vk) => vk,
                    Vk::NeedsLayout(c) => {
                        // A punctuation key in background: its character, typed.
                        if matches!(e, PlannedEvent::KeyDown { .. }) {
                            out.extend(
                                keys::utf16_units(&c.to_string())
                                    .into_iter()
                                    .map(|unit| Msg::Char { unit }),
                            );
                        }
                        continue;
                    }
                };
                let msg = if matches!(e, PlannedEvent::KeyDown { .. }) {
                    WM_KEYDOWN
                } else {
                    WM_KEYUP
                };
                out.push(Msg::Key { msg, vk });
            }
            PlannedEvent::Unicode { text } => {
                for piece in keys::typed(text) {
                    match piece {
                        keys::Typed::Key(vk) => {
                            out.push(Msg::Key { msg: WM_KEYDOWN, vk });
                            out.push(Msg::Key { msg: WM_KEYUP, vk });
                        }
                        keys::Typed::Unit(unit) => out.push(Msg::Char { unit }),
                    }
                }
            }
            PlannedEvent::Sleep { ms } => out.push(Msg::Sleep { ms: *ms }),
        }
    }
    Ok(out)
}

/// lParam of a WM_KEYDOWN or WM_KEYUP: repeat count 1, the scan code, and
/// for key up the previous-state and transition bits.
pub fn key_lparam(msg: u32, scan: u32, extended: bool) -> isize {
    let mut l = 1u32 | ((scan & 0xFF) << 16);
    if extended {
        l |= 1 << 24;
    }
    if msg == WM_KEYUP {
        l |= (1 << 30) | (1 << 31);
    }
    l as i32 as isize
}

/// True when a Win32/WinForms class name identifies a native Edit or RichEdit control.
pub fn is_edit_class(class: &str) -> bool {
    let low = class.to_ascii_lowercase();
    low == "edit" || low.contains("richedit") || low.contains(".edit.")
}

/// True when a Win32/WinForms class name identifies a native Button control.
pub fn is_button_class(class: &str) -> bool {
    let low = class.to_ascii_lowercase();
    low == "button" || low.contains(".button.")
}

/// First pointer coordinate in `events` (e.g. the leading `MouseMove` of a click or scroll).
pub fn first_pointer_point(events: &[PlannedEvent]) -> Option<(f64, f64)> {
    events.iter().find_map(|e| match *e {
        PlannedEvent::MouseMove { x, y } => Some((x, y)),
        _ => None,
    })
}

/// If `events` is a single plain left-click (`[MouseMove, MouseDown(Left), MouseUp(Left)]`),
/// returns its target coordinates `(x, y)`.
pub fn single_left_click_point(events: &[PlannedEvent]) -> Option<(f64, f64)> {
    match events {
        [
            PlannedEvent::MouseMove { x, y },
            PlannedEvent::MouseDown { button: Button::Left },
            PlannedEvent::MouseUp { button: Button::Left },
        ] => Some((*x, *y)),
        _ => None,
    }
}

/// If `events` is a single plain Unicode typing batch (`[PlannedEvent::Unicode { text }]`)
/// with non-empty text, returns that text slice.
pub fn single_unicode_type(events: &[PlannedEvent]) -> Option<&str> {
    match events {
        [PlannedEvent::Unicode { text }] if !text.is_empty() => Some(text.as_str()),
        _ => None,
    }
}

/// lParam with a point: x in the low word, y in the high word, both signed.
pub fn point_lparam(x: i32, y: i32) -> isize {
    (((y as u16 as u32) << 16) | (x as u16 as u32)) as i32 as isize
}

// ---------------------------------------------------------------------------
// Verified Background Ctrl+A Select-All & In-Place Text Replacement (§8.3)
// ---------------------------------------------------------------------------

/// How long `replace_selection` polls field readback after setting value (200 ms).
pub const AX_TYPE_SETTLE_TIMEOUT_MS: u64 = 200;
/// Polling interval during `replace_selection` settle wait (10 ms).
pub const AX_TYPE_SETTLE_STEP_MS: u64 = 10;

/// UTF-16 character range inside a text control (matches Windows `EM_GETSEL` / UIA `TextPattern`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextRange {
    pub start: usize,
    pub len: usize,
}

/// One-shot token proving a verified Background `Ctrl+A` selected the full text
/// of a specific non-password control. Valid ONLY for the immediate next text-
/// replacement command; any intervening command or stop clears it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectedAll {
    pub pid: u32,
    pub start_time: u64,
    pub hwnd: isize,
    pub range: TextRange,
    /// FNV-1a 64-bit hash of the field text at select-all time (detects edits without storing text).
    pub value_hash: u64,
}

/// Manages one-shot `SelectedAll` lifetime across sequential commands.
#[derive(Debug, Default)]
pub struct SelectAllTracker {
    pending: Option<SelectedAll>,
}

impl SelectAllTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Arm the token after a verified `Ctrl+A` (`via: "ax-select-all"`).
    pub fn arm(&mut self, token: SelectedAll) {
        self.pending = Some(token);
    }

    /// Consume the pending token at the start of the NEXT command. Calling this
    /// unconditionally at the entry of every command guarantees `SelectedAll`
    /// can NEVER survive past the immediate next command.
    pub fn take_for_next_command(&mut self) -> Option<SelectedAll> {
        self.pending.take()
    }

    /// Clear any pending token (e.g. on `release_all`, user takeover, or mode change).
    pub fn clear(&mut self) {
        self.pending = None;
    }

    pub fn is_armed(&self) -> bool {
        self.pending.is_some()
    }
}

/// True when `press` keys represent Windows Background Select-All (`ctrl+a` / `control+a`
/// with no keys currently held).
pub fn is_select_all(keys: &[String], held_empty: bool) -> bool {
    if !held_empty || keys.len() != 2 {
        return false;
    }
    let has_a = keys.iter().any(|k| k.eq_ignore_ascii_case("a"));
    let has_ctrl = keys.iter().any(|k| {
        k.eq_ignore_ascii_case("ctrl") || k.eq_ignore_ascii_case("control") || k.eq_ignore_ascii_case("rightcontrol")
    });
    has_a && has_ctrl
}

/// Deterministic FNV-1a 64-bit hash of text so `SelectedAll` detects edits without retaining text.
pub fn hash_field_value(value: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in value.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Normalize editor line endings and non-breaking spaces before verifying AX/UIA readback
/// (1:1 with `Executor.normalizeAXText`).
pub fn normalize_ax_text(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n").replace('\u{00A0}', " ")
}

fn occurrence_count(needle: &str, haystack: &str) -> usize {
    if needle.is_empty() {
        return 0;
    }
    haystack.matches(needle).count()
}

/// True when `after` reflects inserting `text` into `before` (1:1 with `Executor.didAXInsert`).
pub fn did_ax_insert(text: &str, before: &str, after: &str, require_count_increase: bool) -> bool {
    let norm_text = normalize_ax_text(text);
    if norm_text.is_empty() {
        return false;
    }
    let norm_before = normalize_ax_text(before);
    let norm_after = normalize_ax_text(after);
    if norm_after == norm_before || !norm_after.contains(&norm_text) {
        return false;
    }
    if require_count_increase && norm_before.contains(&norm_text) {
        return occurrence_count(&norm_text, &norm_after) > occurrence_count(&norm_text, &norm_before);
    }
    true
}

/// Testable seam for a focused Windows text control (UIA `TextPattern`/`ValuePattern`
/// or classic `EM_SETSEL`/`EM_GETSEL`).
pub trait TextFieldOps {
    fn is_secure(&self) -> bool;
    fn is_editable(&self) -> bool;
    fn matches_focus(&self, pid: u32, start_time: u64, hwnd: isize) -> bool;
    fn read_value(&self) -> Option<String>;
    fn read_selection(&self) -> Option<TextRange>;
    fn select_all(&mut self, len_utf16: usize) -> bool;
    fn set_selected_text(&mut self, text: &str) -> bool;
    fn set_value(&mut self, text: &str) -> bool;
}

/// Execute and verify Background `Ctrl+A` on a non-password editable text control:
/// 1. Confirms target focus, editability, and `!is_secure()`.
/// 2. Selects `0..value.utf16_len`.
/// 3. Reads back selection range to verify `0..len` matched before acknowledging (`via = "ax-select-all"`).
pub fn verify_select_all(
    target: TargetBinding,
    hwnd: isize,
    field: &mut dyn TextFieldOps,
) -> Result<SelectedAll, String> {
    if field.is_secure() || !field.is_editable() || !field.matches_focus(target.pid, target.start_time, hwnd) {
        return Err("stale_target".into());
    }
    let value = field.read_value().ok_or("stale_target")?;
    let expected = TextRange {
        start: 0,
        len: value.encode_utf16().count(),
    };
    if !field.select_all(expected.len) || field.read_selection() != Some(expected) {
        return Err("selection_unverified".into());
    }
    Ok(SelectedAll {
        pid: target.pid,
        start_time: target.start_time,
        hwnd,
        range: expected,
        value_hash: hash_field_value(&value),
    })
}

/// Replace the entire text of a control immediately after a verified Background `Ctrl+A`:
/// 1. Confirms `held_empty`, same bound target instance, same focused `hwnd`, unchanged length,
///    unchanged `value_hash`, and unchanged full-selection range (else `stale_target`).
/// 2. Replaces via `set_selected_text` (`ax-insert`) or `set_value` (`ax-value`) — NEVER appends!
/// 3. Polls readback up to `settle_timeout_ms` in `10ms` steps comparing `normalize_ax_text`.
///    Returns `replacement_unverified` if verification fails.
pub fn replace_selection(
    selection: &SelectedAll,
    text: &str,
    target: TargetBinding,
    held_empty: bool,
    field: &mut dyn TextFieldOps,
    settle_timeout_ms: u64,
    sleep_ms: &mut dyn FnMut(u64),
) -> Result<&'static str, String> {
    if !held_empty
        || selection.pid != target.pid
        || selection.start_time != target.start_time
        || field.is_secure()
        || !field.is_editable()
        || !field.matches_focus(target.pid, target.start_time, selection.hwnd)
    {
        return Err("stale_target".into());
    }
    let Some(current) = field.read_value() else {
        return Err("stale_target".into());
    };
    if current.encode_utf16().count() != selection.range.len
        || hash_field_value(&current) != selection.value_hash
        || field.read_selection() != Some(selection.range)
    {
        return Err("stale_target".into());
    }

    let via = if field.set_selected_text(text) {
        "ax-insert"
    } else if field.set_value(text) {
        "ax-value"
    } else {
        return Err("replacement_unverified".into());
    };

    let expected = normalize_ax_text(text);
    let max_polls = settle_timeout_ms / AX_TYPE_SETTLE_STEP_MS;
    for attempt in 0..=max_polls {
        if let Some(after) = field.read_value()
            && normalize_ax_text(&after) == expected
        {
            return Ok(via);
        }
        if attempt < max_polls {
            sleep_ms(AX_TYPE_SETTLE_STEP_MS);
        }
    }
    Err("replacement_unverified".into())
}

// ---------------------------------------------------------------------------
// OwnWindows & Drive + Private z-order click_stack (§8.4)
// ---------------------------------------------------------------------------

/// Point-in-time copy of Freefall's own overlay click-through HWNDs and interactive rects.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OwnWindowSnapshot {
    /// Freefall HWNDs currently transparent to pointer clicks (`WS_EX_TRANSPARENT`).
    pub click_through: HashSet<isize>,
    /// Global screen rects inside click-through overlays that DO take clicks (e.g. confirm pill, drawings).
    pub taking_clicks: Vec<[f64; 4]>,
}

/// Thread-safe registry of Freefall's own windows (1:1 with `OwnWindows.swift`).
#[derive(Debug, Default)]
pub struct OwnWindowRegistry {
    click_through: HashSet<isize>,
    taking_clicks: BTreeMap<String, Vec<[f64; 4]>>,
    draw_windows: Vec<isize>,
    draw_visible: bool,
}

impl OwnWindowRegistry {
    pub fn new() -> Self {
        Self {
            draw_visible: true,
            ..Self::default()
        }
    }

    pub fn set_click_through(&mut self, hwnd: isize, ignores_mouse: bool) {
        if hwnd == 0 {
            return;
        }
        if ignores_mouse {
            self.click_through.insert(hwnd);
        } else {
            self.click_through.remove(&hwnd);
        }
    }

    pub fn set_taking_clicks(&mut self, source: &str, rects: Vec<[f64; 4]>) {
        self.taking_clicks.insert(source.to_string(), rects);
    }

    pub fn snapshot(&self) -> OwnWindowSnapshot {
        let taking_clicks = self.taking_clicks.values().flatten().copied().collect();
        OwnWindowSnapshot {
            click_through: self.click_through.clone(),
            taking_clicks,
        }
    }

    pub fn set_draw_windows(&mut self, hwnds: Vec<isize>, visible: bool) {
        self.draw_windows = hwnds;
        self.draw_visible = visible;
    }

    pub fn draw_layer(&self) -> (Vec<isize>, bool) {
        (self.draw_windows.clone(), self.draw_visible)
    }
}

/// Point-in-time copy of the process-wide [`crate::overlay::OwnWindows`]
/// registry: the ONE singleton the overlay (confirm pill, drawing cards) writes
/// and Drive + Private `click_stack` reads, so Freefall's own clickable rects
/// always sit on top of the z-order walk.
pub fn own_window_snapshot() -> OwnWindowSnapshot {
    crate::overlay::OwnWindows::shared().snapshot().into()
}

impl From<crate::overlay::OwnWindowsSnapshot> for OwnWindowSnapshot {
    fn from(s: crate::overlay::OwnWindowsSnapshot) -> Self {
        Self {
            click_through: s.click_through,
            taking_clicks: s.taking_clicks.iter().map(|r| [r.x, r.y, r.width, r.height]).collect(),
        }
    }
}

/// Raw top-level window row (in front-to-back z-order) fed to [`click_stack`].
#[derive(Debug, Clone, PartialEq)]
pub struct ClickWindowInput {
    pub hwnd: isize,
    pub pid: u32,
    pub start_time: Option<u64>,
    /// `[x, y, w, h]` in global physical pixels.
    pub rect: [f64; 4],
    pub visible: bool,
    pub cloaked: bool,
    pub iconic: bool,
    /// Layered window opacity (`0` = invisible, skipped).
    pub alpha: u8,
    /// Local-only owning app display/exe name (NEVER transmitted to the brain).
    pub owner_name: Option<String>,
}

/// One window in the front-to-back Drive click stack.
#[derive(Debug, Clone, PartialEq)]
pub struct StackedWindow {
    pub hwnd: isize,
    pub rect: [f64; 4],
    pub is_target: bool,
    /// Local-only owner label for `local_note`; NEVER included in wire errors.
    pub owner: Option<String>,
}

impl StackedWindow {
    pub fn contains(&self, px: f64, py: f64) -> bool {
        px >= self.rect[0] && px < self.rect[0] + self.rect[2] && py >= self.rect[1] && py < self.rect[1] + self.rect[3]
    }
}

/// Build the front-to-back z-order `click_stack` for Drive + Private mode:
/// - Places Freefall's interactive overlay rects (`own.taking_clicks`) on top as blocking.
/// - Drops invisible, cloaked, minimized, zero-alpha, empty-rect, and Freefall's
///   click-through overlay windows (`own.click_through`).
/// - Marks a window `is_target = true` ONLY when it belongs to the exact bound
///   process instance (`pid + start_time`) and is not Freefall itself.
pub fn click_stack(
    windows: &[ClickWindowInput],
    target: TargetBinding,
    own_pid: u32,
    own: &OwnWindowSnapshot,
) -> Vec<StackedWindow> {
    let mut out: Vec<StackedWindow> = own
        .taking_clicks
        .iter()
        .filter(|r| r[2] > 0.0 && r[3] > 0.0)
        .map(|&rect| StackedWindow {
            hwnd: 0,
            rect,
            is_target: false,
            owner: Some("Freefall".into()),
        })
        .collect();

    for w in windows {
        if !w.visible || w.cloaked || w.iconic || w.alpha == 0 || w.rect[2] <= 0.0 || w.rect[3] <= 0.0 {
            continue;
        }
        if w.pid == own_pid && own.click_through.contains(&w.hwnd) {
            continue;
        }
        let is_target = w.pid != own_pid && w.pid == target.pid && w.start_time == Some(target.start_time);
        out.push(StackedWindow {
            hwnd: w.hwnd,
            rect: w.rect,
            is_target,
            owner: w.owner_name.clone(),
        });
    }
    out
}

/// Frontmost window at global `(x, y)` in a z-order `click_stack`.
pub fn hit_test(stack: &[StackedWindow], x: f64, y: f64) -> Option<&StackedWindow> {
    stack.iter().find(|w| w.contains(x, y))
}

/// A planned Drive pointer event that would land off the bound target window.
#[derive(Debug, Clone, PartialEq)]
pub struct OffTarget {
    pub point: (f64, f64),
    pub blocker: Option<StackedWindow>,
}

/// Privacy-separated error pair: `wire_error` goes to the brain (NEVER naming
/// third-party apps), while `local_note` is shown ONLY in local UI/logs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OffTargetReport {
    pub wire_error: String,
    pub local_note: Option<String>,
}

/// Inspect `planned` events against front-to-back `stack`. Returns the first
/// mouse-down, positioned mouse-up, or scroll point not landing on a target window.
/// A bare `MouseUp` with no preceding move (`release mouse`) is NEVER refused so
/// held buttons can always be released cleanly.
pub fn off_target(planned: &[PlannedEvent], stack: &[StackedWindow], pointer: (f64, f64)) -> Option<OffTarget> {
    let mut moved_to: Option<(f64, f64)> = None;
    for e in planned {
        match *e {
            PlannedEvent::MouseMove { x, y } => moved_to = Some((x, y)),
            PlannedEvent::MouseDown { .. } | PlannedEvent::Scroll { .. } => {
                let p = moved_to.unwrap_or(pointer);
                let top = hit_test(stack, p.0, p.1);
                if !top.is_some_and(|w| w.is_target) {
                    return Some(OffTarget {
                        point: p,
                        blocker: top.cloned(),
                    });
                }
            }
            PlannedEvent::MouseUp { .. } => {
                // Only check positioned releases (part of a click/drag); a standalone `release mouse` always passes.
                if let Some(p) = moved_to {
                    let top = hit_test(stack, p.0, p.1);
                    if !top.is_some_and(|w| w.is_target) {
                        return Some(OffTarget {
                            point: p,
                            blocker: top.cloned(),
                        });
                    }
                }
            }
            _ => {}
        }
    }
    None
}

/// Build the brain-safe `off_target_window` wire error and local-only user note
/// (1:1 with `Executor.offTarget`).
///
/// PRIVACY INVARIANT: third-party app/window names NEVER appear in `wire_error`.
pub fn off_target_report(target_app: &str, blocker: Option<&StackedWindow>) -> OffTargetReport {
    match blocker {
        None => OffTargetReport {
            wire_error: format!(
                "off_target_window: that point is not on a visible part of {target_app}'s windows \
                 (a gap or the border around them); aim inside a visible part of the app"
            ),
            local_note: None,
        },
        Some(b) => {
            let note = match b.owner.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(name) => format!("Blocked by {name}"),
                None => "Blocked by another window".into(),
            };
            OffTargetReport {
                wire_error: "off_target_window: blocked by another app's window".into(),
                local_note: Some(note),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_click_is_down_and_up_at_the_planned_point() {
        let ev = [
            PlannedEvent::MouseMove { x: 120.5, y: 40.5 },
            PlannedEvent::MouseDown { button: Button::Left },
            PlannedEvent::MouseUp { button: Button::Left },
        ];
        assert_eq!(
            messages(&ev).unwrap(),
            vec![
                Msg::Mouse {
                    msg: WM_LBUTTONDOWN,
                    x: 120.5,
                    y: 40.5,
                    wparam: MK_LBUTTON
                },
                Msg::Mouse {
                    msg: WM_LBUTTONUP,
                    x: 120.5,
                    y: 40.5,
                    wparam: 0
                },
            ]
        );
        assert!(
            messages(&[PlannedEvent::MouseDown { button: Button::Left }]).is_err(),
            "no point"
        );
    }

    #[test]
    fn text_is_chars_and_named_keys_are_key_messages() {
        let ev = [
            PlannedEvent::Unicode { text: "é😀".into() },
            PlannedEvent::KeyDown { key: "return".into() },
            PlannedEvent::KeyUp { key: "return".into() },
            PlannedEvent::KeyDown { key: ";".into() },
            PlannedEvent::KeyUp { key: ";".into() },
        ];
        let m = messages(&ev).unwrap();
        assert_eq!(m.len(), 3 + 2 + 1);
        assert_eq!(
            m[3],
            Msg::Key {
                msg: WM_KEYDOWN,
                vk: 0x0D
            }
        );
        assert_eq!(m[5], Msg::Char { unit: ';' as u16 });
    }

    #[test]
    fn modifier_shortcuts_are_refused_in_background() {
        let ev = [
            PlannedEvent::KeyDown { key: "control".into() },
            PlannedEvent::KeyDown { key: "s".into() },
        ];
        assert!(messages(&ev).unwrap_err().contains("drive mode"));
    }

    #[test]
    fn wheel_deltas_match_drive_mode() {
        let ev = [
            PlannedEvent::MouseMove { x: 1.0, y: 2.0 },
            PlannedEvent::Scroll { dx: -1, dy: -2 },
        ];
        // Lines, positive up and left: 2 lines down, 1 line right.
        assert_eq!(
            messages(&ev).unwrap(),
            vec![
                Msg::Wheel {
                    msg: WM_MOUSEWHEEL,
                    x: 1.0,
                    y: 2.0,
                    delta: -80
                },
                Msg::Wheel {
                    msg: WM_MOUSEHWHEEL,
                    x: 1.0,
                    y: 2.0,
                    delta: 40
                },
            ]
        );
        // The same numbers drive mode sends through SendInput.
        let drive = keys::records(&ev, [0, 0, 100, 100]).unwrap();
        assert_eq!(
            drive[1],
            keys::Record::Mouse {
                dx: 0,
                dy: 0,
                data: -80,
                flags: keys::MOUSEEVENTF_WHEEL
            }
        );
        assert_eq!(
            drive[2],
            keys::Record::Mouse {
                dx: 0,
                dy: 0,
                data: 40,
                flags: keys::MOUSEEVENTF_HWHEEL
            }
        );
    }

    #[test]
    fn lparams_pack_like_win32() {
        assert_eq!(point_lparam(10, 20), 0x0014_000A);
        assert_eq!(point_lparam(-1, 0), 0x0000_FFFF);
        assert_eq!(key_lparam(WM_KEYDOWN, 0x1C, false), 0x001C_0001);
        assert_eq!(key_lparam(WM_KEYUP, 0x1C, false) as u32, 0xC01C_0001);
    }

    #[test]
    fn unicode_newlines_and_tabs_emit_key_messages() {
        let got = messages(&[PlannedEvent::Unicode {
            text: "a\r\nb\tc".into(),
        }])
        .unwrap();
        let key = |msg, vk| Msg::Key { msg, vk };
        assert_eq!(
            got,
            vec![
                Msg::Char { unit: b'a' as u16 },
                key(WM_KEYDOWN, keys::VK_RETURN),
                key(WM_KEYUP, keys::VK_RETURN),
                Msg::Char { unit: b'b' as u16 },
                key(WM_KEYDOWN, keys::VK_TAB),
                key(WM_KEYUP, keys::VK_TAB),
                Msg::Char { unit: b'c' as u16 },
            ]
        );
    }

    struct FakeTextField {
        secure: bool,
        editable: bool,
        focused_pid: u32,
        focused_start: u64,
        focused_hwnd: isize,
        value: String,
        selection: Option<TextRange>,
        allow_select: bool,
        allow_set_selected: bool,
        allow_set_value: bool,
        settle_delay_polls: usize,
        pending_value: Option<String>,
        reads: usize,
    }

    impl FakeTextField {
        fn new(value: &str, pid: u32, start: u64, hwnd: isize) -> Self {
            FakeTextField {
                secure: false,
                editable: true,
                focused_pid: pid,
                focused_start: start,
                focused_hwnd: hwnd,
                value: value.into(),
                selection: Some(TextRange { start: 0, len: 0 }),
                allow_select: true,
                allow_set_selected: false,
                allow_set_value: true,
                settle_delay_polls: 0,
                pending_value: None,
                reads: 0,
            }
        }
    }

    impl TextFieldOps for FakeTextField {
        fn is_secure(&self) -> bool {
            self.secure
        }
        fn is_editable(&self) -> bool {
            self.editable
        }
        fn matches_focus(&self, pid: u32, start_time: u64, hwnd: isize) -> bool {
            self.focused_pid == pid && self.focused_start == start_time && self.focused_hwnd == hwnd
        }
        fn read_value(&self) -> Option<String> {
            if let Some(p) = &self.pending_value
                && self.reads >= self.settle_delay_polls
            {
                return Some(p.clone());
            }
            Some(self.value.clone())
        }
        fn read_selection(&self) -> Option<TextRange> {
            self.selection
        }
        fn select_all(&mut self, len_utf16: usize) -> bool {
            if !self.allow_select {
                return false;
            }
            self.selection = Some(TextRange {
                start: 0,
                len: len_utf16,
            });
            true
        }
        fn set_selected_text(&mut self, text: &str) -> bool {
            if !self.allow_set_selected {
                return false;
            }
            self.pending_value = Some(text.to_string());
            self.reads = 0;
            true
        }
        fn set_value(&mut self, text: &str) -> bool {
            if !self.allow_set_value {
                return false;
            }
            self.pending_value = Some(text.to_string());
            self.reads = 0;
            true
        }
    }

    #[test]
    fn verified_background_select_all_and_one_shot_replace() {
        let target = TargetBinding {
            pid: 55,
            start_time: 9001,
        };
        assert!(is_select_all(&["ctrl".into(), "a".into()], true));
        assert!(is_select_all(&["control".into(), "A".into()], true));
        assert!(!is_select_all(&["ctrl".into(), "a".into()], false), "held keys present");
        assert!(!is_select_all(&["ctrl".into(), "c".into()], true));

        // Happy path: Ctrl+A verified, immediate next type replaces in place (no append!).
        let mut field = FakeTextField::new("old\r\ntext", 55, 9001, 100);
        let token = verify_select_all(target, 100, &mut field).unwrap();
        let mut tracker = SelectAllTracker::new();
        tracker.arm(token.clone());
        assert!(tracker.is_armed());
        let taken = tracker.take_for_next_command().unwrap();
        assert!(!tracker.is_armed(), "one-shot token consumed immediately");
        assert!(tracker.take_for_next_command().is_none());

        let mut sleeps = 0u64;
        let via = replace_selection(
            &taken,
            "new\ntext",
            target,
            true,
            &mut field,
            AX_TYPE_SETTLE_TIMEOUT_MS,
            &mut |ms| sleeps += ms,
        )
        .unwrap();
        assert_eq!(via, "ax-value");
        assert_eq!(sleeps, 0);

        // Unverified selection (app ignored Ctrl+A) -> selection_unverified.
        let mut stubborn = FakeTextField::new("hello", 55, 9001, 100);
        stubborn.allow_select = false;
        assert_eq!(
            verify_select_all(target, 100, &mut stubborn).unwrap_err(),
            "selection_unverified"
        );

        // Password field is refused before reading/selecting.
        let mut pw = FakeTextField::new("secret", 55, 9001, 100);
        pw.secure = true;
        assert_eq!(verify_select_all(target, 100, &mut pw).unwrap_err(), "stale_target");

        // Field text changed between Ctrl+A and type -> stale_target (never appends!).
        let mut edited = FakeTextField::new("old", 55, 9001, 100);
        let tok = verify_select_all(target, 100, &mut edited).unwrap();
        edited.value = "new".into(); // same length, different hash!
        assert_eq!(
            replace_selection(&tok, "x", target, true, &mut edited, 20, &mut |_| {}).unwrap_err(),
            "stale_target"
        );

        // Write returned true but readback didn't match -> replacement_unverified.
        let mut no_settle = FakeTextField::new("old", 55, 9001, 100);
        let tok = verify_select_all(target, 100, &mut no_settle).unwrap();
        no_settle.settle_delay_polls = 999;
        let mut slept = 0u64;
        assert_eq!(
            replace_selection(&tok, "fresh", target, true, &mut no_settle, 30, &mut |ms| slept += ms).unwrap_err(),
            "replacement_unverified"
        );
        assert_eq!(slept, 30);
    }

    #[test]
    fn overlay_pill_and_drawing_rects_feed_the_shared_click_stack() {
        use crate::overlay::{OwnWindows, Rect};
        // The overlay publishes into the ONE process-wide registry; the Drive
        // click_stack reads the same singleton (no second registry to forget).
        let shared = OwnWindows::shared();
        shared.set_pill_rect(Some(Rect::new(4100.0, 4100.0, 160.0, 34.0)));
        shared.set_taking_clicks("drawings", vec![Rect::new(5000.0, 5000.0, 260.0, 120.0)]);
        let snap = own_window_snapshot();
        assert!(snap.taking_clicks.contains(&[4098.0, 4098.0, 164.0, 38.0]), "{snap:?}");
        assert!(snap.taking_clicks.contains(&[5000.0, 5000.0, 260.0, 120.0]), "{snap:?}");
        let target = TargetBinding {
            pid: 10,
            start_time: 100,
        };
        let app = ClickWindowInput {
            hwnd: 3,
            pid: 10,
            start_time: Some(100),
            rect: [3000.0, 3000.0, 3000.0, 3000.0],
            visible: true,
            cloaked: false,
            iconic: false,
            alpha: 255,
            owner_name: Some("Target".into()),
        };
        let stack = click_stack(&[app], target, 999, &snap);
        let over_pill = hit_test(&stack, 4150.0, 4110.0).unwrap();
        assert!(!over_pill.is_target, "the confirm pill covers the target app");
        let over_card = hit_test(&stack, 5100.0, 5050.0).unwrap();
        assert!(!over_card.is_target, "a drawing card covers the target app");
        assert!(hit_test(&stack, 3500.0, 3500.0).unwrap().is_target);
        shared.set_pill_rect(None);
        shared.set_taking_clicks("drawings", Vec::new());
    }

    #[test]
    fn click_stack_respects_own_windows_and_never_leaks_other_app_names() {
        let target = TargetBinding {
            pid: 10,
            start_time: 100,
        };
        let own_pid = 999;
        let mut reg = OwnWindowRegistry::new();
        reg.set_click_through(1, true); // companion overlay window is click-through
        reg.set_taking_clicks("pill", vec![[120.0, 120.0, 160.0, 34.0]]); // confirm pill takes clicks
        let snap = reg.snapshot();

        let raw_windows = vec![
            ClickWindowInput {
                hwnd: 1,
                pid: own_pid,
                start_time: Some(1),
                rect: [0.0, 0.0, 1920.0, 1080.0],
                visible: true,
                cloaked: false,
                iconic: false,
                alpha: 255,
                owner_name: Some("Freefall".into()),
            },
            ClickWindowInput {
                hwnd: 2,
                pid: 20,
                start_time: Some(200),
                rect: [300.0, 100.0, 200.0, 200.0],
                visible: true,
                cloaked: false,
                iconic: false,
                alpha: 255,
                owner_name: Some("SecretChatApp".into()),
            },
            ClickWindowInput {
                hwnd: 3,
                pid: 10,
                start_time: Some(100),
                rect: [100.0, 100.0, 600.0, 400.0],
                visible: true,
                cloaked: false,
                iconic: false,
                alpha: 255,
                owner_name: Some("Notepad".into()),
            },
        ];

        let stack = click_stack(&raw_windows, target, own_pid, &snap);
        // Click on uncovered target area passes (click-through overlay skipped!).
        let ok_click = [
            PlannedEvent::MouseMove { x: 550.0, y: 200.0 },
            PlannedEvent::MouseDown { button: Button::Left },
            PlannedEvent::MouseUp { button: Button::Left },
        ];
        assert!(off_target(&ok_click, &stack, (0.0, 0.0)).is_none());

        // Click on Freefall confirm pill is blocked by Freefall (not passed to target!).
        let pill_click = [
            PlannedEvent::MouseMove { x: 150.0, y: 130.0 },
            PlannedEvent::MouseDown { button: Button::Left },
        ];
        let hit_pill = off_target(&pill_click, &stack, (0.0, 0.0)).unwrap();
        let rep_pill = off_target_report("Notepad", hit_pill.blocker.as_ref());
        assert_eq!(
            rep_pill.wire_error,
            "off_target_window: blocked by another app's window"
        );
        assert_eq!(rep_pill.local_note.as_deref(), Some("Blocked by Freefall"));

        // Click covered by third-party app NEVER leaks its name in wire_error!
        let covered_click = [
            PlannedEvent::MouseMove { x: 350.0, y: 150.0 },
            PlannedEvent::MouseDown { button: Button::Left },
        ];
        let hit_other = off_target(&covered_click, &stack, (0.0, 0.0)).unwrap();
        let rep_other = off_target_report("Notepad", hit_other.blocker.as_ref());
        assert_eq!(
            rep_other.wire_error,
            "off_target_window: blocked by another app's window"
        );
        assert!(!rep_other.wire_error.contains("SecretChatApp"));
        assert_eq!(rep_other.local_note.as_deref(), Some("Blocked by SecretChatApp"));

        // Bare MouseUp (release mouse) without move is never blocked.
        let bare_up = [PlannedEvent::MouseUp { button: Button::Left }];
        assert!(off_target(&bare_up, &stack, (0.0, 0.0)).is_none());
    }

    #[test]
    fn recognizes_win32_and_winforms_edit_and_button_classes() {
        assert!(is_edit_class("Edit"));
        assert!(is_edit_class("RICHEDIT50W"));
        assert!(is_edit_class("WindowsForms10.EDIT.app.0.141b42a_r8_ad1"));
        assert!(!is_edit_class("WindowsForms10.Window.8.app.0.141b42a_r8_ad1"));

        assert!(is_button_class("Button"));
        assert!(is_button_class("WindowsForms10.BUTTON.app.0.141b42a_r8_ad1"));
        assert!(!is_button_class("Static"));
    }

    #[test]
    fn extracts_single_left_click_and_unicode_type() {
        let click = [
            PlannedEvent::MouseMove { x: 100.0, y: 200.0 },
            PlannedEvent::MouseDown { button: Button::Left },
            PlannedEvent::MouseUp { button: Button::Left },
        ];
        assert_eq!(single_left_click_point(&click), Some((100.0, 200.0)));
        assert_eq!(first_pointer_point(&click), Some((100.0, 200.0)));

        let right_click = [
            PlannedEvent::MouseMove { x: 100.0, y: 200.0 },
            PlannedEvent::MouseDown { button: Button::Right },
            PlannedEvent::MouseUp { button: Button::Right },
        ];
        assert_eq!(single_left_click_point(&right_click), None);

        let typing = [PlannedEvent::Unicode {
            text: "Approved on rl-1".into(),
        }];
        assert_eq!(single_unicode_type(&typing), Some("Approved on rl-1"));
        assert_eq!(first_pointer_point(&typing), None);
    }
}
