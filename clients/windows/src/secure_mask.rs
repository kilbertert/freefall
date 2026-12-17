//! 2-layer `SecureFieldMask`:
//! 1. **Focused element check (fail closed):** queries the focused UIA element
//!    within a short timeout (`MESSAGING_TIMEOUT_S = 0.08`, `FOCUS_WAIT_S = 0.1`).
//!    When focus is inside a password field (`UIA_IsPasswordPropertyId == true`),
//!    secure input/desktop is active, UIPI/access is denied, the app times out,
//!    or a web area cannot prove it has no password field, the frame is **HELD**
//!    (no screen pixels leave the machine) and `client.state` reports
//!    `frames_held` + `frames_held_since`.
//! 2. **Visible password field blackout (best effort):** scans visible windows
//!    for `IsPassword == true` rects (`SCAN_TTL_S = 0.5`, `SCAN_MAX_NODES = 1500`,
//!    `SCAN_DEADLINE_S = 0.3`) and paints solid black over every rect in the
//!    BGRA/RGB frame buffer **BEFORE** downscaling or JPEG encoding, and exposes
//!    those rects to `DrawBoard` for `draw_secure_field` checks.

use std::collections::HashMap;

use crate::frame::{self, Bgra};
use crate::uia::UiaElement;

/// Short UIA messaging timeout per element (80 ms, matching `SecureFieldMask.messagingTimeout`).
pub const MESSAGING_TIMEOUT_S: f64 = 0.08;
/// Max time a frame waits for the focused-element probe (100 ms, matching `SecureFieldMask.focusWait`).
pub const FOCUS_WAIT_S: f64 = 0.10;
/// Visible window password scan cache TTL (0.5 s).
pub const SCAN_TTL_S: f64 = 0.5;
/// Max UIA nodes walked during a visible window password scan.
pub const SCAN_MAX_NODES: usize = 1500;
/// Deadline for a visible window password scan (0.3 s).
pub const SCAN_DEADLINE_S: f64 = 0.3;

/// Deep web-area clean cache TTL (1.0 s).
pub const PAGE_TTL_S: f64 = 1.0;
/// Deep web-area background refresh interval (0.5 s).
pub const PAGE_REFRESH_S: f64 = 0.5;
/// Max text fields returned by a web-area search predicate before capping.
pub const PAGE_SEARCH_LIMIT: usize = 1000;
/// Max UIA nodes walked during a deep web-area scan.
pub const PAGE_MAX_NODES: usize = 3000;
/// Deadline for a deep web-area scan (0.3 s).
pub const PAGE_DEADLINE_S: f64 = 0.3;
/// Prune cached page-check entries older than this (10 s).
pub const PAGE_CACHE_PRUNE_S: f64 = 10.0;

/// Pixel margin added around each password field rect before blackout (matching `Capture.swift:685`).
pub const BLACKOUT_MARGIN_PX: f64 = 2.0;
/// Point expansion around password field rects for `draw_secure_field` overlap checks (§4.3).
pub const DRAW_SECURE_MARGIN_PT: f64 = 4.0;
/// Anchor box side length (28x28) when testing a point-anchored drawing against password rects (§4.3).
pub const DRAW_ANCHOR_BOX_PT: f64 = 28.0;

/// Exact 6 fail-closed frame hold reasons (spec §8.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HoldReason {
    PasswordField,
    SecureInput,
    AxDenied,
    AxTimeout,
    WebAreaDeep,
    UnknownFocus,
}

impl HoldReason {
    /// Wire identifier for `client.state.frames_held`.
    pub fn wire_code(self) -> &'static str {
        match self {
            HoldReason::PasswordField => "passwordField",
            HoldReason::SecureInput => "secureInput",
            HoldReason::AxDenied => "axDenied",
            HoldReason::AxTimeout => "axTimeout",
            HoldReason::WebAreaDeep => "webAreaDeep",
            HoldReason::UnknownFocus => "unknownFocus",
        }
    }

    /// Exact user-facing overlay message (spec §8.2).
    pub fn overlay_message(self) -> &'static str {
        match self {
            HoldReason::PasswordField => "Paused: password field focused",
            HoldReason::SecureInput => "Paused: secure input active",
            HoldReason::AxDenied => "Paused: cannot verify focused field",
            HoldReason::AxTimeout => "Paused: focused app not responding",
            HoldReason::WebAreaDeep => "Paused: checking web page for password fields",
            HoldReason::UnknownFocus => "Paused: cannot verify focused field",
        }
    }

    /// Local diagnostic log line (never sent to the brain).
    pub fn log_line(self) -> &'static str {
        match self {
            HoldReason::PasswordField => "frame held: a password field is focused",
            HoldReason::SecureInput => "frame held: secure input or secure desktop is active",
            HoldReason::AxDenied => "frame held: UI Automation access denied (elevated window or UIPI)",
            HoldReason::AxTimeout => "frame held: focused application timed out",
            HoldReason::WebAreaDeep => "frame held: focused web page could not be confirmed free of password fields",
            HoldReason::UnknownFocus => "frame held: focused element could not be verified safe",
        }
    }
}

/// Which desktop scope the frame covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaskScope {
    /// Full display capture (`front_pid` is the foreground app's pid, if known).
    Screen { front_pid: Option<u32> },
    /// Private mode: bound target application only.
    App { pid: u32 },
}

impl MaskScope {
    pub fn scan_pid(self) -> Option<u32> {
        match self {
            MaskScope::Screen { front_pid } => front_pid,
            MaskScope::App { pid } => Some(pid),
        }
    }
}

/// Outcome of the Layer-1 focused-element UIA probe.
#[derive(Debug, Clone, PartialEq)]
pub enum FocusProbe {
    /// Confirmed non-password element focused.
    Safe,
    /// Confirmed no element focused.
    None,
    /// Focused element has `UIA_IsPasswordPropertyId == true` (fail-closed hold).
    Password { rect: Option<[f64; 4]> },
    /// Secure desktop / UAC / OS secure input active (fail-closed hold).
    SecureInput,
    /// UIPI / `E_ACCESSDENIED` / UIA unavailable (fail-closed hold).
    AccessDenied,
    /// Focused app did not respond within `FOCUS_WAIT_S` (fail-closed hold).
    Timeout,
    /// Browser `Document` / web area reported as focused; requires deep page scan.
    WebArea { page_id: u64 },
    /// Any other unreadable/unknown focus state (fail-closed hold).
    Unknown,
}

/// Outcome of a deep web-area scan (`PAGE_MAX_NODES = 3000`, `PAGE_DEADLINE_S = 0.3`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageCheck {
    Clean,
    FoundPassword,
    Capped,
    Failed,
}

/// Result of scanning a process's visible windows for `IsPassword == true` rects.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VisibleScan {
    pub rects: Vec<[f64; 4]>,
    pub capped: bool,
}

/// What capture must do for one frame.
#[derive(Debug, Clone, PartialEq)]
pub enum MaskVerdict {
    /// Paint every rect solid black in the BGRA/RGB frame buffer BEFORE downscale/JPEG, then send.
    Mask(Vec<[f64; 4]>),
    /// Fail closed: drop the frame completely; report `frames_held` and `frames_held_since`.
    Hold { reason: HoldReason, since: f64 },
}

/// Current hold snapshot for `client.state`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HoldStatus {
    pub reason: HoldReason,
    pub since: f64,
}

#[derive(Debug, Clone)]
struct CachedScan {
    pid: u32,
    at: f64,
    rects: Vec<[f64; 4]>,
    capped: bool,
}

/// 2-layer password field protector (pure state machine, testable on any OS).
#[derive(Debug, Default)]
pub struct SecureFieldMask {
    last_scan: Option<CachedScan>,
    page_checks: HashMap<u64, (f64, PageCheck)>,
    active_hold: Option<HoldStatus>,
    last_rects: Vec<[f64; 4]>,
}

fn is_valid_rect(r: [f64; 4]) -> bool {
    r.iter().all(|v| v.is_finite()) && r[2] > 0.0 && r[3] > 0.0
}

impl SecureFieldMask {
    pub fn new() -> Self {
        Self::default()
    }

    /// Current hold status (`None` when frames are flowing).
    pub fn hold_status(&self) -> Option<HoldStatus> {
        self.active_hold
    }

    /// Latest known password field rectangles (for `DrawBoard` `draw_secure_field` checks).
    pub fn known_password_rects(&self) -> &[[f64; 4]] {
        &self.last_rects
    }

    /// Record a freshly completed visible-window password scan for `pid`.
    pub fn record_scan(&mut self, pid: u32, now: f64, scan: VisibleScan) {
        let rects: Vec<[f64; 4]> = scan.rects.into_iter().filter(|&r| is_valid_rect(r)).collect();
        self.last_rects = rects.clone();
        self.last_scan = Some(CachedScan {
            pid,
            at: now,
            rects,
            capped: scan.capped,
        });
    }

    /// Record a freshly completed deep web-area page check.
    pub fn record_page_check(&mut self, page_id: u64, now: f64, result: PageCheck) {
        self.page_checks.retain(|_, (at, _)| now - *at < PAGE_CACHE_PRUNE_S);
        self.page_checks.insert(page_id, (now, result));
    }

    /// True if the visible scan for `pid` is missing, belongs to another process, or expired (`SCAN_TTL_S`).
    pub fn scan_due(&self, pid: u32, now: f64) -> bool {
        match &self.last_scan {
            Some(c) if c.pid == pid => now - c.at >= SCAN_TTL_S,
            _ => true,
        }
    }

    /// True if a deep web-area page check needs to be started/refreshed (`PAGE_REFRESH_S`).
    pub fn page_check_due(&self, page_id: u64, now: f64) -> bool {
        match self.page_checks.get(&page_id) {
            Some((at, _)) => now - *at >= PAGE_REFRESH_S,
            None => true,
        }
    }

    /// True if the most recent visible scan for `pid` hit `SCAN_MAX_NODES` or `SCAN_DEADLINE_S`.
    pub fn scan_was_capped(&self, pid: u32) -> bool {
        self.last_scan.as_ref().is_some_and(|c| c.pid == pid && c.capped)
    }

    fn hold(&mut self, reason: HoldReason, now: f64) -> MaskVerdict {
        let since = match self.active_hold {
            Some(prev) if prev.reason == reason => prev.since,
            _ => now,
        };
        self.active_hold = Some(HoldStatus { reason, since });
        MaskVerdict::Hold { reason, since }
    }

    /// Evaluate both layers for a single frame at monotonic timestamp `now`.
    ///
    /// `scan_fn` is called synchronously when the visible-window scan cache is missing or stale
    /// (`SCAN_TTL_S = 0.5s`); `page_fn` is called when focus is on a web area and its page check
    /// is due (`PAGE_REFRESH_S = 0.5s`).
    pub fn evaluate(
        &mut self,
        scope: MaskScope,
        now: f64,
        focus_probe: FocusProbe,
        scan_fn: &mut dyn FnMut(u32) -> VisibleScan,
        page_fn: &mut dyn FnMut(u64) -> PageCheck,
    ) -> MaskVerdict {
        // Layer 1: Fail-closed focused element check.
        let web_page = match focus_probe {
            FocusProbe::Safe | FocusProbe::None => None,
            FocusProbe::Password { rect } => {
                if let Some(r) = rect.filter(|&r| is_valid_rect(r))
                    && !self.last_rects.contains(&r)
                {
                    self.last_rects.push(r);
                }
                return self.hold(HoldReason::PasswordField, now);
            }
            FocusProbe::SecureInput => return self.hold(HoldReason::SecureInput, now),
            FocusProbe::AccessDenied => return self.hold(HoldReason::AxDenied, now),
            FocusProbe::Timeout => return self.hold(HoldReason::AxTimeout, now),
            FocusProbe::Unknown => return self.hold(HoldReason::UnknownFocus, now),
            FocusProbe::WebArea { page_id } => Some(page_id),
        };

        // Deep web-area verification when focus is inside a browser document that didn't name a child.
        if let Some(page_id) = web_page {
            if self.page_check_due(page_id, now) {
                let res = page_fn(page_id);
                self.record_page_check(page_id, now, res);
            }
            let clean = self
                .page_checks
                .get(&page_id)
                .is_some_and(|(at, res)| now - *at < PAGE_TTL_S && *res == PageCheck::Clean);
            if !clean {
                return self.hold(HoldReason::WebAreaDeep, now);
            }
        }

        // Layer 2: Best-effort visible window scan for any on-screen password fields.
        let mut rects = Vec::new();
        if let Some(pid) = scope.scan_pid() {
            if self.scan_due(pid, now) {
                let found = scan_fn(pid);
                self.record_scan(pid, now, found);
            }
            if let Some(c) = &self.last_scan
                && c.pid == pid
            {
                rects.extend_from_slice(&c.rects);
            }
        }
        self.last_rects = rects.clone();
        self.active_hold = None;
        MaskVerdict::Mask(rects)
    }

    /// Paint solid black over every password rect in `bgra` BEFORE downscaling/JPEG encoding.
    pub fn mask_bgra(img: &mut Bgra, region: [f64; 4], rects: &[[f64; 4]]) -> usize {
        frame::blackout_bgra(img, region, rects, BLACKOUT_MARGIN_PX)
    }

    /// Paint solid black over every password rect in a packed 24-bit RGB buffer BEFORE encoding.
    pub fn mask_rgb24(rgb: &mut [u8], width: u32, height: u32, region: [f64; 4], rects: &[[f64; 4]]) -> usize {
        frame::blackout_rgb24(rgb, width, height, region, rects, BLACKOUT_MARGIN_PX)
    }
}

/// Extract every `IsPassword == true` bounding rect from a UIA element tree (bounded by `max_nodes`).
/// Never descends into children of a password element and never reads its value.
pub fn scan_uia_password_rects(roots: &[UiaElement], max_nodes: usize) -> VisibleScan {
    let mut out = VisibleScan::default();
    let mut stack: Vec<&UiaElement> = roots.iter().rev().collect();
    let mut seen = 0usize;
    while let Some(el) = stack.pop() {
        if seen >= max_nodes {
            out.capped = true;
            break;
        }
        seen += 1;
        if el.is_password {
            let r = [
                el.rect[0] as f64,
                el.rect[1] as f64,
                el.rect[2] as f64,
                el.rect[3] as f64,
            ];
            if is_valid_rect(r) {
                out.rects.push(r);
            }
            continue;
        }
        for c in el.children.iter().rev() {
            stack.push(c);
        }
    }
    out
}

/// Deep web-area page check over a UIA subtree (`PAGE_MAX_NODES = 3000`):
/// stops immediately on any `is_password == true`, returns `Capped` if node budget exceeded.
pub fn check_uia_web_area(root: &UiaElement, max_nodes: usize) -> PageCheck {
    let mut stack = vec![root];
    let mut seen = 0usize;
    while let Some(el) = stack.pop() {
        if seen >= max_nodes {
            return PageCheck::Capped;
        }
        seen += 1;
        if el.is_password {
            return PageCheck::FoundPassword;
        }
        for c in el.children.iter().rev() {
            stack.push(c);
        }
    }
    PageCheck::Clean
}

fn rects_intersect(a: [f64; 4], b: [f64; 4]) -> bool {
    a[0] < b[0] + b[2] && a[0] + a[2] > b[0] && a[1] < b[1] + b[3] && a[1] + a[3] > b[1]
}

/// True when a drawing's bounding box intersects ANY known password field rect expanded by
/// `DRAW_SECURE_MARGIN_PT` (4 pt), triggering `draw_secure_field` (spec §4.3).
pub fn intersects_secure_field(password_rects: &[[f64; 4]], draw_rect: [f64; 4]) -> bool {
    if !is_valid_rect(draw_rect) {
        return false;
    }
    password_rects.iter().any(|&pw| {
        if !is_valid_rect(pw) {
            return false;
        }
        let expanded = [
            pw[0] - DRAW_SECURE_MARGIN_PT,
            pw[1] - DRAW_SECURE_MARGIN_PT,
            pw[2] + 2.0 * DRAW_SECURE_MARGIN_PT,
            pw[3] + 2.0 * DRAW_SECURE_MARGIN_PT,
        ];
        rects_intersect(draw_rect, expanded)
    })
}

/// True when a point-anchored drawing's 28x28 box intersects ANY password field rect (§4.3).
pub fn anchor_intersects_secure_field(password_rects: &[[f64; 4]], x: f64, y: f64) -> bool {
    let half = DRAW_ANCHOR_BOX_PT / 2.0;
    intersects_secure_field(
        password_rects,
        [x - half, y - half, DRAW_ANCHOR_BOX_PT, DRAW_ANCHOR_BOX_PT],
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::uia::control;

    fn solid_bgra(w: u32, h: u32, bgr: [u8; 3]) -> Bgra {
        let mut img = Bgra::black(w, h);
        for px in img.data.chunks_exact_mut(4) {
            px[0] = bgr[0];
            px[1] = bgr[1];
            px[2] = bgr[2];
            px[3] = 255;
        }
        img
    }

    #[test]
    fn layer1_fails_closed_on_every_unsafe_focus_state() {
        let mut mask = SecureFieldMask::new();
        let cases = [
            (
                FocusProbe::Password {
                    rect: Some([10.0, 20.0, 100.0, 24.0]),
                },
                HoldReason::PasswordField,
                "Paused: password field focused",
            ),
            (
                FocusProbe::SecureInput,
                HoldReason::SecureInput,
                "Paused: secure input active",
            ),
            (
                FocusProbe::AccessDenied,
                HoldReason::AxDenied,
                "Paused: cannot verify focused field",
            ),
            (
                FocusProbe::Timeout,
                HoldReason::AxTimeout,
                "Paused: focused app not responding",
            ),
            (
                FocusProbe::Unknown,
                HoldReason::UnknownFocus,
                "Paused: cannot verify focused field",
            ),
        ];
        for (i, (probe, expected_reason, expected_msg)) in cases.into_iter().enumerate() {
            let t = 10.0 + i as f64;
            let verdict = mask.evaluate(
                MaskScope::App { pid: 42 },
                t,
                probe,
                &mut |_| panic!("scan must not run when focus holds"),
                &mut |_| PageCheck::Clean,
            );
            assert_eq!(
                verdict,
                MaskVerdict::Hold {
                    reason: expected_reason,
                    since: t
                }
            );
            assert_eq!(expected_reason.overlay_message(), expected_msg);
        }
        // Holding for the same reason preserves `since`.
        let v1 = mask.evaluate(
            MaskScope::App { pid: 42 },
            50.0,
            FocusProbe::Password { rect: None },
            &mut |_| VisibleScan::default(),
            &mut |_| PageCheck::Clean,
        );
        let v2 = mask.evaluate(
            MaskScope::App { pid: 42 },
            51.5,
            FocusProbe::Password { rect: None },
            &mut |_| VisibleScan::default(),
            &mut |_| PageCheck::Clean,
        );
        assert_eq!(
            v1,
            MaskVerdict::Hold {
                reason: HoldReason::PasswordField,
                since: 50.0
            }
        );
        assert_eq!(
            v2,
            MaskVerdict::Hold {
                reason: HoldReason::PasswordField,
                since: 50.0
            }
        );
    }

    #[test]
    fn layer2_masks_visible_password_rects_in_bgra_and_rgb_before_encoding() {
        let mut mask = SecureFieldMask::new();
        let pw_rect = [20.0, 10.0, 30.0, 10.0];
        let mut scan_calls = 0;
        let verdict = mask.evaluate(
            MaskScope::Screen { front_pid: Some(7) },
            1.0,
            FocusProbe::Safe,
            &mut |_| {
                scan_calls += 1;
                VisibleScan {
                    rects: vec![pw_rect],
                    capped: false,
                }
            },
            &mut |_| PageCheck::Clean,
        );
        assert_eq!(verdict, MaskVerdict::Mask(vec![pw_rect]));
        assert_eq!(scan_calls, 1);
        assert!(mask.hold_status().is_none());

        // Second frame within SCAN_TTL_S reuses cached scan.
        let verdict2 = mask.evaluate(
            MaskScope::Screen { front_pid: Some(7) },
            1.2,
            FocusProbe::Safe,
            &mut |_| {
                scan_calls += 1;
                VisibleScan::default()
            },
            &mut |_| PageCheck::Clean,
        );
        assert_eq!(verdict2, MaskVerdict::Mask(vec![pw_rect]));
        assert_eq!(scan_calls, 1);

        // Paint solid black in BGRA buffer before downscale/JPEG.
        let mut bgra = solid_bgra(100, 50, [200, 150, 100]);
        let painted = SecureFieldMask::mask_bgra(&mut bgra, [0.0, 0.0, 100.0, 50.0], &[pw_rect]);
        assert_eq!(painted, 1);
        // Inside password rect + 2px margin -> solid black [0, 0, 0, 255].
        let px = |x: usize, y: usize| {
            let i = (y * 100 + x) * 4;
            &bgra.data[i..i + 4]
        };
        assert_eq!(px(25, 15), &[0, 0, 0, 255]);
        assert_eq!(px(18, 8), &[0, 0, 0, 255], "2px margin blacked out");
        // Outside password rect -> untouched.
        assert_eq!(px(5, 5), &[200, 150, 100, 255]);

        // Also works on RGB24 buffers.
        let mut rgb = vec![180u8; 100 * 50 * 3];
        let painted_rgb = SecureFieldMask::mask_rgb24(&mut rgb, 100, 50, [0.0, 0.0, 100.0, 50.0], &[pw_rect]);
        assert_eq!(painted_rgb, 1);
        let rpx = |x: usize, y: usize| &rgb[(y * 100 + x) * 3..(y * 100 + x) * 3 + 3];
        assert_eq!(rpx(25, 15), &[0, 0, 0]);
        assert_eq!(rpx(5, 5), &[180, 180, 180]);
    }

    #[test]
    fn web_area_deep_scan_holds_on_password_or_cap_and_allows_when_clean() {
        let mut mask = SecureFieldMask::new();
        let v_found = mask.evaluate(
            MaskScope::App { pid: 99 },
            1.0,
            FocusProbe::WebArea { page_id: 123 },
            &mut |_| VisibleScan::default(),
            &mut |_| PageCheck::FoundPassword,
        );
        assert_eq!(
            v_found,
            MaskVerdict::Hold {
                reason: HoldReason::WebAreaDeep,
                since: 1.0
            }
        );

        let v_clean = mask.evaluate(
            MaskScope::App { pid: 99 },
            2.0,
            FocusProbe::WebArea { page_id: 456 },
            &mut |_| VisibleScan::default(),
            &mut |_| PageCheck::Clean,
        );
        assert_eq!(v_clean, MaskVerdict::Mask(vec![]));

        let v_capped = mask.evaluate(
            MaskScope::App { pid: 99 },
            3.0,
            FocusProbe::WebArea { page_id: 789 },
            &mut |_| VisibleScan::default(),
            &mut |_| PageCheck::Capped,
        );
        assert!(matches!(
            v_capped,
            MaskVerdict::Hold {
                reason: HoldReason::WebAreaDeep,
                ..
            }
        ));
    }

    #[test]
    fn uia_scan_collects_password_rects_and_draw_overlap_blocks_them() {
        let mut pw = UiaElement {
            control_type: control::EDIT,
            is_password: true,
            rect: [50, 60, 120, 24],
            ..Default::default()
        };
        pw.children.push(UiaElement {
            control_type: control::TEXT,
            is_password: true,
            rect: [52, 62, 10, 10],
            ..Default::default()
        });
        let win = UiaElement {
            control_type: control::WINDOW,
            rect: [0, 0, 400, 300],
            children: vec![pw],
            ..Default::default()
        };
        let scan = scan_uia_password_rects(std::slice::from_ref(&win), SCAN_MAX_NODES);
        assert!(!scan.capped);
        assert_eq!(scan.rects, vec![[50.0, 60.0, 120.0, 24.0]]);
        assert_eq!(check_uia_web_area(&win, PAGE_MAX_NODES), PageCheck::FoundPassword);
        // 4pt expansion around [50, 60, 120, 24] covers [46..174, 56..88].
        assert!(intersects_secure_field(&scan.rects, [47.0, 57.0, 5.0, 5.0]));
        assert!(!intersects_secure_field(&scan.rects, [0.0, 0.0, 20.0, 20.0]));
        assert!(anchor_intersects_secure_field(&scan.rects, 40.0, 70.0));
    }
}
