//! Client-side safety: Esc twice stops everything, user input interrupts the
//! agent, the session mode gates every command, pointer tolerance filters
//! drift for assistive devices, and confirmations default to deny. Mirrors
//! `KillSwitch`, `PointerTolerance`, and `InputArbiter` in the Swift client.

use serde::{Deserialize, Serialize};

use crate::protocol::{Mode, Point};

/// Tag put on every input event the agent posts, so the monitor can tell agent
/// input from the user's. Same value as the Python core and the Swift client.
pub const EVENT_TAG: i64 = 0x05C7_D1FE;

#[derive(Debug, Clone, Default)]
pub struct KillSwitch {
    window_s: f64,
    last_escape: Option<f64>,
    reason: Option<String>,
}

impl KillSwitch {
    pub fn new() -> Self {
        KillSwitch {
            window_s: 1.0,
            last_escape: None,
            reason: None,
        }
    }
    pub fn stopped(&self) -> bool {
        self.reason.is_some()
    }
    pub fn reason(&self) -> Option<&str> {
        self.reason.as_deref()
    }
    /// Returns true when this Esc is the second within the window.
    pub fn on_escape(&mut self, t: f64) -> bool {
        if let Some(last) = self.last_escape
            && t - last >= 0.0
            && t - last <= self.window_s
        {
            self.trigger("Esc pressed twice");
            self.last_escape = None;
            return true;
        }
        self.last_escape = Some(t);
        false
    }
    pub fn trigger(&mut self, why: &str) {
        if self.reason.is_none() {
            self.reason = Some(why.to_string());
        }
    }
    pub fn reset(&mut self) {
        self.reason = None;
        self.last_escape = None;
    }
}

/// How much pointer motion counts as "you took control" (Settings > Safety).
/// Mirrors macOS `PointerTolerance`:
/// - `Sensitive`: 2 motion events within 0.25 s, any distance.
/// - `Standard` (default): 3 motion events within 0.25 s, any distance.
/// - `Assistive`: 3 motion events within 0.50 s that travel at least 48 pt in a
///   straight line, so gamepad/head-pointer drift and jitter never stop a task
///   while a deliberate move still does.
///
/// Only pointer motion changes: clicks, keys, drags, and scroll always interrupt
/// while busy, and Esc twice always stops everything. Background mode keeps
/// `Standard` (`effective_for`).
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum PointerTolerance {
    Sensitive,
    #[default]
    Standard,
    Assistive,
}

impl PointerTolerance {
    pub const ALL: [PointerTolerance; 3] = [
        PointerTolerance::Sensitive,
        PointerTolerance::Standard,
        PointerTolerance::Assistive,
    ];

    pub fn move_threshold(self) -> usize {
        match self {
            PointerTolerance::Sensitive => 2,
            PointerTolerance::Standard | PointerTolerance::Assistive => 3,
        }
    }

    pub fn move_window_s(self) -> f64 {
        match self {
            PointerTolerance::Assistive => 0.5,
            PointerTolerance::Sensitive | PointerTolerance::Standard => 0.25,
        }
    }

    pub fn min_travel_pt(self) -> f64 {
        match self {
            PointerTolerance::Assistive => 48.0,
            PointerTolerance::Sensitive | PointerTolerance::Standard => 0.0,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            PointerTolerance::Sensitive => "sensitive",
            PointerTolerance::Standard => "standard",
            PointerTolerance::Assistive => "assistive",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "sensitive" => Some(PointerTolerance::Sensitive),
            "standard" => Some(PointerTolerance::Standard),
            "assistive" => Some(PointerTolerance::Assistive),
            _ => None,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            PointerTolerance::Sensitive => "Sensitive",
            PointerTolerance::Standard => "Standard",
            PointerTolerance::Assistive => "Assistive",
        }
    }

    pub fn note(self) -> &'static str {
        match self {
            PointerTolerance::Sensitive => "The smallest pointer move stops a task.",
            PointerTolerance::Standard => "A short pointer move stops a task.",
            PointerTolerance::Assistive => {
                "For gamepad, head and other assistive pointers: drift is ignored, a deliberate move still stops a task."
            }
        }
    }

    /// Takeover detection uses the chosen tolerance in Drive and Dry-run,
    /// and always keeps `Standard` in Background.
    pub fn effective_for(self, mode: Mode) -> Self {
        if mode == Mode::Background {
            PointerTolerance::Standard
        } else {
            self
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserEventKind {
    KeyDown { escape: bool },
    KeyUp,
    MouseDown,
    MouseUp,
    MouseMove,
    MouseDrag,
    Scroll,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UserEvent {
    pub kind: UserEventKind,
    /// The tag the OS reports for the event (`EVENT_TAG` for agent input).
    pub tag: i64,
    pub t: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Ignore,
    /// The user took over: NACK pending commands, release held input.
    Interrupt,
    /// Esc twice: stop everything, end Live, release everything.
    KillAll,
}

#[derive(Debug, Clone)]
pub struct InputArbiter {
    pub kill: KillSwitch,
    pub move_threshold: usize,
    pub move_window_s: f64,
    /// Straight-line travel (points) from oldest motion inside the window to newest; 0 = any distance.
    pub min_travel_pt: f64,
    moves: Vec<(f64, Option<Point>)>,
    last_user_input: Option<f64>,
}

impl Default for InputArbiter {
    fn default() -> Self {
        Self::new()
    }
}

impl InputArbiter {
    pub fn new() -> Self {
        Self::with_tolerance(PointerTolerance::Standard)
    }

    pub fn with_tolerance(tolerance: PointerTolerance) -> Self {
        let mut a = InputArbiter {
            kill: KillSwitch::new(),
            move_threshold: PointerTolerance::Standard.move_threshold(),
            move_window_s: PointerTolerance::Standard.move_window_s(),
            min_travel_pt: PointerTolerance::Standard.min_travel_pt(),
            moves: Vec::new(),
            last_user_input: None,
        };
        a.apply(tolerance);
        a
    }

    /// Apply the motion rule of `tolerance` and clear buffered motion samples.
    pub fn apply(&mut self, tolerance: PointerTolerance) {
        self.move_threshold = tolerance.move_threshold();
        self.move_window_s = tolerance.move_window_s();
        self.min_travel_pt = tolerance.min_travel_pt();
        self.moves.clear();
    }

    pub fn last_user_input(&self) -> Option<f64> {
        self.last_user_input
    }

    pub fn idle_for(&self, now: f64) -> f64 {
        self.last_user_input.map_or(f64::INFINITY, |t| now - t)
    }

    pub fn observe(&mut self, e: UserEvent, agent_busy: bool) -> Decision {
        self.observe_at(e, None, agent_busy)
    }

    /// Observe a user input event with optional pointer coordinates (global points)
    /// for straight-line travel filtering under [`PointerTolerance::Assistive`].
    pub fn observe_at(&mut self, e: UserEvent, pos: Option<Point>, agent_busy: bool) -> Decision {
        if e.tag == EVENT_TAG {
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
            UserEventKind::MouseMove => {
                self.moves.retain(|(t, _)| e.t - *t <= self.move_window_s);
                self.moves.push((e.t, pos));
                if self.moves.len() < self.move_threshold {
                    return Decision::Ignore;
                }
                if self.min_travel_pt > 0.0
                    && let Some((_, Some(start))) = self.moves.first()
                    && let Some(end) = pos
                {
                    let travel = (end.x - start.x).hypot(end.y - start.y);
                    if travel >= self.min_travel_pt {
                        Decision::Interrupt
                    } else {
                        Decision::Ignore
                    }
                } else {
                    Decision::Interrupt
                }
            }
            UserEventKind::KeyUp | UserEventKind::MouseUp => Decision::Ignore,
        }
    }
}

/// What a client without UI answers to `confirm.request`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConfirmPolicy {
    #[default]
    Deny,
    Approve,
}

/// May a command with `cmd_mode` run in a session in `session_mode`?
/// Err is the `bad_command` reason sent back.
pub fn check_mode(session_mode: Mode, cmd_mode: Option<Mode>, drive_consent: bool, bound: bool) -> Result<(), String> {
    if let Some(m) = cmd_mode
        && m != session_mode
    {
        return Err(format!(
            "bad_command: mode {} in a {} session",
            m.as_str(),
            session_mode.as_str()
        ));
    }
    match session_mode {
        Mode::DryRun => Ok(()),
        // Defense in depth: the brain never sends acting lines in guide, and
        // the client refuses them anyway (like the Swift Executor).
        Mode::Guide => Err("bad_command: guide mode never acts".into()),
        Mode::Background if !bound => Err("no_target_app".into()),
        Mode::Background => Ok(()),
        Mode::Drive if !drive_consent => Err("bad_command: drive needs consent".into()),
        Mode::Drive => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(escape: bool, t: f64) -> UserEvent {
        UserEvent {
            kind: UserEventKind::KeyDown { escape },
            tag: 0,
            t,
        }
    }

    fn drift(a: &mut InputArbiter, events: usize, span: f64, travel: f64) -> Decision {
        let mut last = Decision::Ignore;
        for i in 0..events {
            let k = if events > 1 {
                i as f64 / (events - 1) as f64
            } else {
                0.0
            };
            let ev = UserEvent {
                kind: UserEventKind::MouseMove,
                tag: 0,
                t: 10.0 + span * k,
            };
            last = a.observe_at(
                ev,
                Some(Point {
                    x: 500.0 + travel * k,
                    y: 300.0,
                }),
                true,
            );
        }
        last
    }

    #[test]
    fn escape_twice_within_a_second_kills() {
        let mut a = InputArbiter::new();
        assert_eq!(a.observe(key(true, 0.0), false), Decision::Ignore);
        assert_eq!(a.observe(key(true, 1.5), false), Decision::Ignore); // too slow: starts again
        assert_eq!(a.observe(key(true, 2.2), true), Decision::KillAll);
        assert!(a.kill.stopped());
    }

    #[test]
    fn agent_input_is_ignored_and_user_input_interrupts() {
        let mut a = InputArbiter::new();
        let ours = UserEvent {
            kind: UserEventKind::MouseDown,
            tag: EVENT_TAG,
            t: 0.0,
        };
        assert_eq!(a.observe(ours, true), Decision::Ignore);
        assert_eq!(
            a.observe(
                UserEvent {
                    kind: UserEventKind::MouseDown,
                    tag: 0,
                    t: 0.1
                },
                true
            ),
            Decision::Interrupt
        );
        assert_eq!(a.observe(key(false, 0.2), false), Decision::Ignore);
        let mv = |t| UserEvent {
            kind: UserEventKind::MouseMove,
            tag: 0,
            t,
        };
        assert_eq!(a.observe(mv(1.0), true), Decision::Ignore);
        assert_eq!(a.observe(mv(1.1), true), Decision::Ignore);
        assert_eq!(a.observe(mv(1.2), true), Decision::Interrupt);
    }

    #[test]
    fn standard_is_the_default_and_equals_the_old_rule() {
        let fresh = InputArbiter::new();
        let standard = InputArbiter::with_tolerance(PointerTolerance::Standard);
        assert_eq!(fresh.move_threshold, 3);
        assert_eq!(fresh.move_window_s, 0.25);
        assert_eq!(fresh.min_travel_pt, 0.0);
        assert_eq!(standard.move_threshold, fresh.move_threshold);
        assert_eq!(standard.move_window_s, fresh.move_window_s);
        assert_eq!(standard.min_travel_pt, fresh.min_travel_pt);
        assert_eq!(PointerTolerance::parse("standard"), Some(PointerTolerance::Standard));
        assert_eq!(PointerTolerance::default(), PointerTolerance::Standard);
    }

    #[test]
    fn standard_counts_events_at_any_distance() {
        let mut a = InputArbiter::with_tolerance(PointerTolerance::Standard);
        assert_eq!(drift(&mut a, 2, 0.2, 500.0), Decision::Ignore);
        let mut a = InputArbiter::with_tolerance(PointerTolerance::Standard);
        assert_eq!(drift(&mut a, 3, 0.2, 0.0), Decision::Interrupt);
        let mut a = InputArbiter::with_tolerance(PointerTolerance::Standard);
        assert_eq!(drift(&mut a, 3, 0.26, 100.0), Decision::Ignore);
        let mut a = InputArbiter::with_tolerance(PointerTolerance::Standard);
        assert_eq!(drift(&mut a, 3, 0.24, 100.0), Decision::Interrupt);
    }

    #[test]
    fn sensitive_stops_on_two_events() {
        let mut a = InputArbiter::with_tolerance(PointerTolerance::Sensitive);
        assert_eq!(drift(&mut a, 1, 0.0, 0.0), Decision::Ignore);
        let mut a = InputArbiter::with_tolerance(PointerTolerance::Sensitive);
        assert_eq!(drift(&mut a, 2, 0.2, 0.0), Decision::Interrupt);
        let mut a = InputArbiter::with_tolerance(PointerTolerance::Sensitive);
        assert_eq!(drift(&mut a, 2, 0.26, 50.0), Decision::Ignore);
    }

    #[test]
    fn assistive_ignores_drift_below_48_points() {
        // Just below: 47.9 pt in 0.45 s across 20 events.
        let mut a = InputArbiter::with_tolerance(PointerTolerance::Assistive);
        assert_eq!(drift(&mut a, 20, 0.45, 47.9), Decision::Ignore);
        // Just above: 48.1 pt.
        let mut a = InputArbiter::with_tolerance(PointerTolerance::Assistive);
        assert_eq!(drift(&mut a, 20, 0.45, 48.1), Decision::Interrupt);
        // Diagonal straight-line travel: 30 x 40 = 50 pt.
        let mut a = InputArbiter::with_tolerance(PointerTolerance::Assistive);
        let mut d = Decision::Ignore;
        for i in 0..3 {
            let ev = UserEvent {
                kind: UserEventKind::MouseMove,
                tag: 0,
                t: 1.0 + 0.1 * i as f64,
            };
            d = a.observe_at(
                ev,
                Some(Point {
                    x: 15.0 * i as f64,
                    y: 20.0 * i as f64,
                }),
                true,
            );
        }
        assert_eq!(d, Decision::Interrupt);
        // Jitter in place (28 pt wobble) never stops a task.
        let mut a = InputArbiter::with_tolerance(PointerTolerance::Assistive);
        for i in 0..200 {
            let wobble = if i % 2 == 0 { 10.0 } else { -10.0 };
            let ev = UserEvent {
                kind: UserEventKind::MouseMove,
                tag: 0,
                t: i as f64 * 0.02,
            };
            assert_ne!(
                a.observe_at(
                    ev,
                    Some(Point {
                        x: 400.0 + wobble,
                        y: 300.0 - wobble,
                    }),
                    true
                ),
                Decision::Interrupt
            );
        }
        // Slow drift (90 pt/s -> 45 pt inside 0.5 s) never stops a task.
        let mut a = InputArbiter::with_tolerance(PointerTolerance::Assistive);
        for i in 0..300 {
            let ev = UserEvent {
                kind: UserEventKind::MouseMove,
                tag: 0,
                t: i as f64 * 0.01,
            };
            assert_ne!(
                a.observe_at(
                    ev,
                    Some(Point {
                        x: i as f64 * 0.9,
                        y: 0.0,
                    }),
                    true
                ),
                Decision::Interrupt
            );
        }
        // Below event count (2 events), even a 400 pt jump does not interrupt.
        let mut a = InputArbiter::with_tolerance(PointerTolerance::Assistive);
        assert_eq!(drift(&mut a, 2, 0.1, 400.0), Decision::Ignore);
    }

    #[test]
    fn only_motion_changes_clicks_keys_and_esc_still_stop() {
        for t in PointerTolerance::ALL {
            let mut a = InputArbiter::with_tolerance(t);
            let ev = |kind, time| UserEvent { kind, tag: 0, t: time };
            assert_eq!(a.observe(ev(UserEventKind::MouseDown, 1.0), true), Decision::Interrupt);
            assert_eq!(a.observe(key(false, 2.0), true), Decision::Interrupt);
            assert_eq!(a.observe(ev(UserEventKind::Scroll, 3.0), true), Decision::Interrupt);
            assert_eq!(a.observe(ev(UserEventKind::MouseDrag, 4.0), true), Decision::Interrupt);
            assert_eq!(a.observe(key(true, 5.0), false), Decision::Ignore);
            assert_eq!(a.observe(key(true, 5.5), false), Decision::KillAll);

            // Idle: nothing interrupts.
            let mut idle = InputArbiter::with_tolerance(t);
            for i in 0..10 {
                let m = ev(UserEventKind::MouseMove, i as f64 * 0.01);
                assert_eq!(
                    idle.observe_at(
                        m,
                        Some(Point {
                            x: i as f64 * 40.0,
                            y: 0.0
                        }),
                        false
                    ),
                    Decision::Ignore
                );
            }
        }
    }

    #[test]
    fn background_keeps_standard() {
        for t in PointerTolerance::ALL {
            assert_eq!(t.effective_for(Mode::Background), PointerTolerance::Standard);
            assert_eq!(t.effective_for(Mode::Drive), t);
            assert_eq!(t.effective_for(Mode::DryRun), t);
        }
    }

    #[test]
    fn modes_gate_commands() {
        assert!(check_mode(Mode::DryRun, Some(Mode::DryRun), false, false).is_ok());
        assert!(check_mode(Mode::DryRun, Some(Mode::Drive), true, true).is_err());
        assert_eq!(
            check_mode(Mode::Background, None, false, false),
            Err("no_target_app".into())
        );
        assert!(check_mode(Mode::Drive, None, false, true).is_err());
        assert!(check_mode(Mode::Drive, None, true, false).is_ok());
        assert!(
            check_mode(Mode::Guide, None, true, true).is_err(),
            "guide never acts, even bound and consented"
        );
        assert!(check_mode(Mode::Guide, Some(Mode::Guide), true, true).is_err());
        assert_eq!(ConfirmPolicy::default(), ConfirmPolicy::Deny);
    }
}
