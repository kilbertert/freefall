//! Low-level keyboard and mouse hook data to the core's user events, pure.
//! The real monitor (`win::monitor`) installs WH_KEYBOARD_LL and WH_MOUSE_LL
//! on a thread of its own, never swallows an event (always CallNextHookEx),
//! and feeds these to the session: Esc twice stops everything, other user
//! input while the agent works takes over.
//!
//! The agent's own SendInput records carry `EVENT_TAG` in dwExtraInfo, so the
//! arbiter ignores them. Input injected by any other program has another tag
//! and counts as the user's, which is the safe side. Background mode posts
//! window messages that never pass through these hooks.

use std::collections::BTreeSet;

use freefall_client_core::protocol::Mode;
use freefall_client_core::safety::{Decision, EVENT_TAG, KillSwitch, UserEvent, UserEventKind};

pub const WM_KEYDOWN: u32 = 0x0100;
pub const WM_KEYUP: u32 = 0x0101;
pub const WM_SYSKEYDOWN: u32 = 0x0104;
pub const WM_SYSKEYUP: u32 = 0x0105;
pub const WM_MOUSEMOVE: u32 = 0x0200;
pub const WM_LBUTTONDOWN: u32 = 0x0201;
pub const WM_LBUTTONUP: u32 = 0x0202;
pub const WM_RBUTTONDOWN: u32 = 0x0204;
pub const WM_RBUTTONUP: u32 = 0x0205;
pub const WM_MBUTTONDOWN: u32 = 0x0207;
pub const WM_MBUTTONUP: u32 = 0x0208;
pub const WM_MOUSEWHEEL: u32 = 0x020A;
pub const WM_XBUTTONDOWN: u32 = 0x020B;
pub const WM_XBUTTONUP: u32 = 0x020C;
pub const WM_MOUSEHWHEEL: u32 = 0x020E;
pub const VK_ESCAPE: u32 = 0x1B;

/// What a GetMessageW return value means for a message loop: a message to
/// dispatch (non-zero), WM_QUIT (0), or an error (-1). Treating -1 as a
/// message, as `BOOL::as_bool` does, spins the loop forever.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pumped {
    Message,
    Quit,
    Failed,
}

pub fn pumped(get_message: i32) -> Pumped {
    match get_message {
        0 => Pumped::Quit,
        -1 => Pumped::Failed,
        _ => Pumped::Message,
    }
}

/// When the hook thread dies, Esc twice can no longer be seen: the session
/// stops as if the user pressed it (fail-safe), and the run ends.
pub fn hooks_lost(t: f64) -> [UserEvent; 2] {
    let esc = |t| UserEvent {
        kind: UserEventKind::KeyDown { escape: true },
        tag: 0,
        t,
    };
    [esc(t), esc(t + 0.01)]
}

/// Input that stops a typed line in drive mode: a key or button press or a
/// scroll by the user, not the agent's own tagged input. Releases and plain
/// pointer moves do not count.
pub fn counts_as_user_input(e: &UserEvent) -> bool {
    e.tag != EVENT_TAG
        && matches!(
            e.kind,
            UserEventKind::KeyDown { .. } | UserEventKind::MouseDown | UserEventKind::Scroll
        )
}

/// KBDLLHOOKSTRUCT fields to an event. `extra` is dwExtraInfo.
pub fn keyboard(wparam: u32, vk: u32, extra: usize, t: f64) -> Option<UserEvent> {
    let kind = match wparam {
        WM_KEYDOWN | WM_SYSKEYDOWN => UserEventKind::KeyDown {
            escape: vk == VK_ESCAPE,
        },
        WM_KEYUP | WM_SYSKEYUP => UserEventKind::KeyUp,
        _ => return None,
    };
    Some(UserEvent {
        kind,
        tag: extra as i64,
        t,
    })
}

/// MSLLHOOKSTRUCT fields to an event. `extra` is dwExtraInfo.
pub fn mouse(wparam: u32, extra: usize, t: f64) -> Option<UserEvent> {
    let kind = match wparam {
        WM_MOUSEMOVE => UserEventKind::MouseMove,
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN => UserEventKind::MouseDown,
        WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP | WM_XBUTTONUP => UserEventKind::MouseUp,
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => UserEventKind::Scroll,
        _ => return None,
    };
    Some(UserEvent {
        kind,
        tag: extra as i64,
        t,
    })
}

// ---------------------------------------------------------------------------
// PointerTolerance drift filter (1:1 with Safety.swift §8.4)
// ---------------------------------------------------------------------------

/// How much pointer motion counts as "user took control" (Settings > Safety).
///
/// - `Sensitive`: 2 motion events within 0.25 s, any distance.
/// - `Standard` (default): 3 motion events within 0.25 s, any distance.
/// - `Assistive`: 3 motion events within 0.50 s AND straight-line travel >= 48 pt
///   (scaled by active monitor DPI), ignoring gamepad/head-pointer drift while
///   still stopping on deliberate motion.
///
/// Clicks, keys, scrolls always interrupt in every tolerance; Esc twice always stops everything.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PointerTolerance {
    Sensitive,
    #[default]
    Standard,
    Assistive,
}

impl PointerTolerance {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "sensitive" => Some(Self::Sensitive),
            "standard" => Some(Self::Standard),
            "assistive" => Some(Self::Assistive),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Sensitive => "sensitive",
            Self::Standard => "standard",
            Self::Assistive => "assistive",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Sensitive => "Sensitive",
            Self::Standard => "Standard",
            Self::Assistive => "Assistive",
        }
    }

    pub fn note(self) -> &'static str {
        match self {
            Self::Sensitive => "The smallest pointer move stops a task.",
            Self::Standard => "A short pointer move stops a task.",
            Self::Assistive => {
                "For gamepad, head and other assistive pointers: drift is ignored, a deliberate move still stops a task."
            }
        }
    }

    pub fn move_threshold(self) -> usize {
        match self {
            Self::Sensitive => 2,
            Self::Standard | Self::Assistive => 3,
        }
    }

    pub fn move_window_s(self) -> f64 {
        match self {
            Self::Sensitive | Self::Standard => 0.25,
            Self::Assistive => 0.50,
        }
    }

    /// Straight-line travel threshold in logical points (`48 pt` for Assistive, `0` otherwise).
    pub fn min_travel_pt(self) -> f64 {
        match self {
            Self::Sensitive | Self::Standard => 0.0,
            Self::Assistive => 48.0,
        }
    }

    /// Straight-line travel threshold in physical pixels on a monitor with `dpi_scale` (e.g. 1.5 at 150%).
    pub fn min_travel_px(self, dpi_scale: f64) -> f64 {
        let scale = if dpi_scale.is_finite() && dpi_scale > 0.0 {
            dpi_scale
        } else {
            1.0
        };
        self.min_travel_pt() * scale
    }

    /// Effective tolerance for `mode`: ALWAYS `Standard` in `Background`, user's chosen preset in `Drive`/`DryRun`/`Guide`.
    pub fn effective(self, mode: Mode) -> Self {
        if mode == Mode::Background { Self::Standard } else { self }
    }
}

/// Low-level input event carrying pointer coordinates for `PointerTolerance::Assistive` travel filtering.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ObservedInput {
    pub kind: UserEventKind,
    pub tag: i64,
    pub t: f64,
    pub x: Option<f64>,
    pub y: Option<f64>,
}

impl ObservedInput {
    pub fn is_ours(&self) -> bool {
        self.tag == EVENT_TAG
    }
}

/// `MSLLHOOKSTRUCT` fields (including screen `x, y`) to an [`ObservedInput`].
pub fn mouse_at(wparam: u32, x: f64, y: f64, extra: usize, t: f64) -> Option<ObservedInput> {
    let base = mouse(wparam, extra, t)?;
    Some(ObservedInput {
        kind: base.kind,
        tag: base.tag,
        t: base.t,
        x: Some(x),
        y: Some(y),
    })
}

/// `KBDLLHOOKSTRUCT` fields to an [`ObservedInput`].
pub fn keyboard_input(wparam: u32, vk: u32, extra: usize, t: f64) -> Option<ObservedInput> {
    let base = keyboard(wparam, vk, extra, t)?;
    Some(ObservedInput {
        kind: base.kind,
        tag: base.tag,
        t: base.t,
        x: None,
        y: None,
    })
}

/// User-priority arbiter supporting `PointerTolerance` (`Sensitive` / `Standard` / `Assistive`)
/// with Per-Monitor-V2 DPI scaling for straight-line travel filtering.
#[derive(Debug, Clone)]
pub struct ToleranceArbiter {
    pub kill: KillSwitch,
    tolerance: PointerTolerance,
    dpi_scale: f64,
    moves: Vec<(f64, Option<f64>, Option<f64>)>,
    last_user_input: Option<f64>,
}

impl Default for ToleranceArbiter {
    fn default() -> Self {
        Self::new(PointerTolerance::Standard, 1.0)
    }
}

impl ToleranceArbiter {
    pub fn new(tolerance: PointerTolerance, dpi_scale: f64) -> Self {
        Self {
            kill: KillSwitch::new(),
            tolerance,
            dpi_scale: if dpi_scale.is_finite() && dpi_scale > 0.0 {
                dpi_scale
            } else {
                1.0
            },
            moves: Vec::new(),
            last_user_input: None,
        }
    }

    pub fn tolerance(&self) -> PointerTolerance {
        self.tolerance
    }

    pub fn apply(&mut self, tolerance: PointerTolerance) {
        self.tolerance = tolerance;
        self.moves.clear();
    }

    pub fn set_dpi_scale(&mut self, dpi_scale: f64) {
        if dpi_scale.is_finite() && dpi_scale > 0.0 {
            self.dpi_scale = dpi_scale;
        }
    }

    pub fn last_user_input(&self) -> Option<f64> {
        self.last_user_input
    }

    pub fn observe(&mut self, e: ObservedInput, agent_busy: bool) -> Decision {
        if e.is_ours() {
            return Decision::Ignore;
        }
        if let UserEventKind::KeyDown { escape: true } = e.kind {
            self.last_user_input = Some(e.t);
            if self.kill.on_escape(e.t) {
                return Decision::KillAll;
            }
            return if agent_busy {
                Decision::Interrupt
            } else {
                Decision::Ignore
            };
        }
        self.last_user_input = Some(e.t);
        if !agent_busy {
            return Decision::Ignore;
        }
        match e.kind {
            UserEventKind::KeyDown { .. }
            | UserEventKind::MouseDown
            | UserEventKind::MouseDrag
            | UserEventKind::Scroll => Decision::Interrupt,
            UserEventKind::KeyUp | UserEventKind::MouseUp => Decision::Ignore,
            UserEventKind::MouseMove => {
                let window = self.tolerance.move_window_s();
                self.moves.retain(|(old_t, _, _)| e.t - *old_t <= window);
                self.moves.push((e.t, e.x, e.y));
                if self.moves.len() < self.tolerance.move_threshold() {
                    return Decision::Ignore;
                }
                let min_travel = self.tolerance.min_travel_px(self.dpi_scale);
                if min_travel > 0.0
                    && let Some((_, Some(ax), Some(ay))) = self.moves.first().copied()
                    && let (Some(bx), Some(by)) = (e.x, e.y)
                {
                    let dist = (bx - ax).hypot(by - ay);
                    return if dist >= min_travel {
                        Decision::Interrupt
                    } else {
                        Decision::Ignore
                    };
                }
                Decision::Interrupt
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Refused chords & modified-type guard (§8.4, 1:1 with Executor.swift)
// ---------------------------------------------------------------------------

pub const SESSION_CHORD_REFUSED: &str =
    "bad_command: system chord (lock, security screen or Task Manager) is never sent";
pub const APP_ONLY_CHORD_REFUSED: &str = "bad_command: system shortcut (Start menu, app switcher, screenshot or desktop key) \
     is not sent while keys go only to the shared app";
pub const MODIFIED_TYPE_REFUSED: &str =
    "bad_command: text is not typed while ctrl or win is held (it would run shortcuts); release them first";

/// Normalize key names for chord comparison: fold right-hand modifiers to left,
/// normalize `ctrl`/`cmd`/`option`/`esc`/`del` aliases, drop `fn`/`globe`.
pub fn chord_keys<S: AsRef<str>>(keys: &[S]) -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    for raw in keys {
        let low = raw.as_ref().trim().to_ascii_lowercase();
        let canonical = match low.as_str() {
            "ctrl" | "control" | "rightcontrol" | "rctrl" | "lctrl" => "control",
            "shift" | "rightshift" | "rshift" | "lshift" => "shift",
            "alt" | "option" | "rightoption" | "rightalt" | "ralt" | "lalt" => "alt",
            "win" | "cmd" | "rightcmd" | "rightwin" | "lwin" | "rwin" | "super" | "meta" => "win",
            "esc" | "escape" => "escape",
            "del" | "forwarddelete" | "delete" => "delete",
            "fn" | "globe" | "" => continue,
            other => other,
        };
        set.insert(canonical.to_string());
    }
    set
}

fn matches_any_chord(set: &BTreeSet<String>, list: &[&[&str]]) -> bool {
    list.iter()
        .any(|chord| set.len() == chord.len() && chord.iter().all(|k| set.contains(*k)))
}

/// Windows session-level chords refused in EVERY acting mode:
/// `Ctrl+Alt+Del`, `Win+L`, `Ctrl+Shift+Esc`.
const SESSION_CHORDS: &[&[&str]] = &[
    &["control", "alt", "delete"],
    &["win", "l"],
    &["control", "shift", "escape"],
];

/// Windows system shortcuts refused whenever keys stay in one app (Private Drive & Background):
/// bare `Win`, `Alt+Tab`, `Alt+Shift+Tab`, `Win+Tab`, `Alt+Esc`, `Alt+Shift+Esc`, `Alt+F4`,
/// `Win+D`, `Win+M`, `Win+Shift+S`, `Win+R`, `Win+E`, `Win+X`.
const APP_ONLY_CHORDS: &[&[&str]] = &[
    &["win"],
    &["alt", "tab"],
    &["alt", "shift", "tab"],
    &["win", "tab"],
    &["alt", "escape"],
    &["alt", "shift", "escape"],
    &["alt", "f4"],
    &["win", "d"],
    &["win", "m"],
    &["win", "shift", "s"],
    &["win", "r"],
    &["win", "e"],
    &["win", "x"],
];

/// True if `keys` (including any already-held keys) form a Windows session-level chord.
pub fn is_session_chord<S: AsRef<str>>(keys: &[S]) -> bool {
    matches_any_chord(&chord_keys(keys), SESSION_CHORDS)
}

/// True if `keys` form an app-leaving Windows system shortcut refused in Private Drive / Background.
pub fn is_app_only_chord<S: AsRef<str>>(keys: &[S]) -> bool {
    matches_any_chord(&chord_keys(keys), APP_ONLY_CHORDS)
}

/// Return the refusal error string if pressing `keys` (combined with any held keys) is forbidden,
/// or `None` if allowed.
pub fn refused_chord<S: AsRef<str>>(keys: &[S], app_only: bool) -> Option<&'static str> {
    let set = chord_keys(keys);
    if matches_any_chord(&set, SESSION_CHORDS) {
        return Some(SESSION_CHORD_REFUSED);
    }
    if app_only && matches_any_chord(&set, APP_ONLY_CHORDS) {
        return Some(APP_ONLY_CHORD_REFUSED);
    }
    None
}

/// Refuse `type "..."` while `Ctrl` or `Win` is held down (otherwise typed letters trigger shortcuts).
pub fn modified_type_refused<S: AsRef<str>>(held_keys: &[S]) -> Option<&'static str> {
    let set = chord_keys(held_keys);
    if set.contains("control") || set.contains("win") {
        Some(MODIFIED_TYPE_REFUSED)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::EXTRA_INFO;
    use freefall_client_core::safety::InputArbiter;

    #[test]
    fn user_escape_twice_kills_and_agent_input_is_ignored() {
        let mut a = InputArbiter::new();
        let esc = |t| keyboard(WM_KEYDOWN, VK_ESCAPE, 0, t).unwrap();
        assert_eq!(a.observe(esc(0.0), true), Decision::Interrupt);
        assert_eq!(a.observe(esc(0.4), true), Decision::KillAll);
        // The agent's own Esc (tagged) never counts toward Esc twice.
        let mut a = InputArbiter::new();
        let ours = |t| keyboard(WM_KEYDOWN, VK_ESCAPE, EXTRA_INFO, t).unwrap();
        assert_eq!(a.observe(ours(0.0), true), Decision::Ignore);
        assert_eq!(a.observe(ours(0.1), true), Decision::Ignore);
        assert!(!a.kill.stopped());
    }

    #[test]
    fn a_failed_message_loop_stops_instead_of_spinning() {
        assert_eq!(pumped(1), Pumped::Message);
        assert_eq!(pumped(0), Pumped::Quit);
        assert_eq!(pumped(-1), Pumped::Failed, "-1 is an error, not a message");
        let mut a = InputArbiter::new();
        let d: Vec<Decision> = hooks_lost(5.0).into_iter().map(|e| a.observe(e, false)).collect();
        assert_eq!(d.last(), Some(&Decision::KillAll), "losing the hooks stops the session");
    }

    #[test]
    fn user_clicks_take_over_and_unknown_messages_are_skipped() {
        let mut a = InputArbiter::new();
        assert_eq!(
            a.observe(mouse(WM_LBUTTONDOWN, 0, 1.0).unwrap(), true),
            Decision::Interrupt
        );
        assert_eq!(
            a.observe(mouse(WM_LBUTTONDOWN, EXTRA_INFO, 1.1).unwrap(), true),
            Decision::Ignore
        );
        assert_eq!(
            keyboard(WM_SYSKEYDOWN, 0x12, 0, 0.0).unwrap().kind,
            UserEventKind::KeyDown { escape: false }
        );
        assert_eq!(mouse(WM_MOUSEHWHEEL, 0, 0.0).unwrap().kind, UserEventKind::Scroll);
        assert!(mouse(0x0999, 0, 0.0).is_none());
        assert!(keyboard(0x0999, VK_ESCAPE, 0, 0.0).is_none());
    }

    #[test]
    fn only_the_users_presses_and_scrolls_stop_a_typed_line() {
        let user = |e: Option<UserEvent>| counts_as_user_input(&e.unwrap());
        assert!(user(keyboard(WM_KEYDOWN, VK_ESCAPE, 0, 0.0)));
        assert!(user(keyboard(WM_SYSKEYDOWN, 0x12, 0, 0.0)));
        assert!(user(mouse(WM_RBUTTONDOWN, 0, 0.0)));
        assert!(user(mouse(WM_MOUSEWHEEL, 0, 0.0)));
        // The agent's own typing is tagged and never stops itself.
        assert!(!user(keyboard(WM_KEYDOWN, 0x41, EXTRA_INFO, 0.0)));
        assert!(!user(mouse(WM_LBUTTONDOWN, EXTRA_INFO, 0.0)));
        // Releases and a bumped mouse do not count.
        assert!(!user(keyboard(WM_KEYUP, 0x10, 0, 0.0)));
        assert!(!user(mouse(WM_LBUTTONUP, 0, 0.0)));
        assert!(!user(mouse(WM_MOUSEMOVE, 0, 0.0)));
    }

    #[test]
    fn pointer_tolerance_drift_filter_and_dpi_scaling() {
        // Background ALWAYS uses Standard; Drive/DryRun keep chosen preset.
        assert_eq!(
            PointerTolerance::Assistive.effective(Mode::Background),
            PointerTolerance::Standard
        );
        assert_eq!(
            PointerTolerance::Assistive.effective(Mode::Drive),
            PointerTolerance::Assistive
        );
        assert_eq!(
            PointerTolerance::Sensitive.effective(Mode::DryRun),
            PointerTolerance::Sensitive
        );

        // Sensitive: 2 moves within 0.25 s interrupt.
        let mut sens = ToleranceArbiter::new(PointerTolerance::Sensitive, 1.0);
        assert_eq!(
            sens.observe(mouse_at(WM_MOUSEMOVE, 10.0, 10.0, 0, 1.0).unwrap(), true),
            Decision::Ignore
        );
        assert_eq!(
            sens.observe(mouse_at(WM_MOUSEMOVE, 11.0, 10.0, 0, 1.1).unwrap(), true),
            Decision::Interrupt
        );

        // Standard: 3 moves within 0.25 s interrupt even with small travel.
        let mut std_arb = ToleranceArbiter::new(PointerTolerance::Standard, 1.0);
        assert_eq!(
            std_arb.observe(mouse_at(WM_MOUSEMOVE, 10.0, 10.0, 0, 1.0).unwrap(), true),
            Decision::Ignore
        );
        assert_eq!(
            std_arb.observe(mouse_at(WM_MOUSEMOVE, 11.0, 10.0, 0, 1.05).unwrap(), true),
            Decision::Ignore
        );
        assert_eq!(
            std_arb.observe(mouse_at(WM_MOUSEMOVE, 12.0, 10.0, 0, 1.10).unwrap(), true),
            Decision::Interrupt
        );

        // Assistive at 150% DPI (1.5x): 48pt * 1.5 = 72px straight-line travel required.
        let mut assist = ToleranceArbiter::new(PointerTolerance::Assistive, 1.5);
        // Small jitter (< 72px) is ignored even after many moves.
        for i in 0..6 {
            let x = 100.0 + (i % 2) as f64 * 12.0;
            assert_eq!(
                assist.observe(
                    mouse_at(WM_MOUSEMOVE, x, 100.0, 0, 2.0 + i as f64 * 0.05).unwrap(),
                    true
                ),
                Decision::Ignore
            );
        }
        // Deliberate move >= 72px within 0.50 s interrupts!
        assert_eq!(
            assist.observe(mouse_at(WM_MOUSEMOVE, 180.0, 100.0, 0, 2.35).unwrap(), true),
            Decision::Interrupt
        );
        // Clicks always interrupt even under Assistive.
        assert_eq!(
            assist.observe(mouse_at(WM_LBUTTONDOWN, 180.0, 100.0, 0, 3.0).unwrap(), true),
            Decision::Interrupt
        );
    }

    #[test]
    fn refused_chords_and_modified_type_guard_match_windows_rules() {
        // Session chords refused even when app_only == false.
        for chord in [
            vec!["ctrl", "alt", "delete"],
            vec!["rightcontrol", "option", "forwarddelete"],
            vec!["win", "l"],
            vec!["cmd", "L"],
            vec!["ctrl", "shift", "esc"],
        ] {
            assert!(is_session_chord(&chord), "{chord:?}");
            assert_eq!(refused_chord(&chord, false), Some(SESSION_CHORD_REFUSED));
            assert_eq!(refused_chord(&chord, true), Some(SESSION_CHORD_REFUSED));
        }

        // App-only chords allowed in full-screen Drive, refused in Private Drive / Background.
        for chord in [
            vec!["win"],
            vec!["alt", "tab"],
            vec!["win", "tab"],
            vec!["alt", "esc"],
            vec!["alt", "f4"],
            vec!["win", "d"],
            vec!["win", "m"],
            vec!["win", "shift", "s"],
            vec!["win", "r"],
            vec!["win", "e"],
            vec!["win", "x"],
        ] {
            assert!(is_app_only_chord(&chord), "{chord:?}");
            assert_eq!(refused_chord(&chord, false), None, "{chord:?}");
            assert_eq!(refused_chord(&chord, true), Some(APP_ONLY_CHORD_REFUSED), "{chord:?}");
        }

        // Ordinary in-app shortcuts remain allowed.
        assert_eq!(refused_chord(&["ctrl", "c"], true), None);
        assert_eq!(refused_chord(&["ctrl", "a"], true), None);

        // Modified typing refused while Ctrl or Win is held; Shift alone is allowed.
        assert_eq!(modified_type_refused(&["ctrl"]), Some(MODIFIED_TYPE_REFUSED));
        assert_eq!(modified_type_refused(&["rightcmd"]), Some(MODIFIED_TYPE_REFUSED));
        assert_eq!(modified_type_refused(&["shift"]), None);
        assert_eq!(modified_type_refused(&[] as &[&str]), None);
    }
}
