//! Plain-words data disclosure copy, consent tracking, live tooltip wording,
//! and the `480 × 250` [`DisclosureView`] modal.
//!
//! 1:1 parity with `app/Sources/FreefallCore/Disclosure.swift` and
//! `app/Sources/FreefallApp/ShareView.swift`.

use super::canvas::{Canvas, Point, Rect};
use super::theme::{BuddyState, Palette, Radius, ThemeMode, TypeScale};
use super::widgets::{HitList, draw_card, draw_dropdown_field, draw_link_button, draw_primary_button};

/// Logical dimensions of the standalone Disclosure modal (`ShareView.swift:71`).
pub const DISCLOSURE_WIDTH: f32 = 480.0;
pub const DISCLOSURE_HEIGHT: f32 = 250.0;
pub const DISCLOSURE_PADDING: f32 = 28.0;

/// Plain-words Private-mode hint shown alongside the mode toggle link.
pub const PRIVATE_MODE_HINT: &str = "Private mode sends only the windows of one app you pick.";

/// Window title and primary heading for the disclosure modal.
pub const DISCLOSURE_HEADING: &str = "What leaves your computer";

/// Capture scope: full screen or one bound app (Private mode).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum CaptureMode {
    #[default]
    Screen,
    App,
}

/// Consent record for data recipients (`Disclosure.Consent` in Swift).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DisclosureConsent {
    accepted: Option<Vec<String>>,
}

impl DisclosureConsent {
    pub fn new() -> Self {
        Self { accepted: None }
    }

    pub fn from_stored(stored: Option<Vec<String>>) -> Self {
        Self {
            accepted: stored.map(|mut list| {
                list.sort();
                list.dedup();
                list
            }),
        }
    }

    /// Recipients in `recipients` not yet covered by saved consent, preserving order.
    pub fn unaccepted(&self, recipients: &[String]) -> Vec<String> {
        let Some(accepted) = &self.accepted else {
            return recipients.to_vec();
        };
        recipients
            .iter()
            .filter(|r| !accepted.iter().any(|a| a == *r))
            .cloned()
            .collect()
    }

    /// True once accepted at least once AND every current recipient is covered.
    /// An empty recipient list (local-only) still requires first-time acceptance.
    pub fn covers(&self, recipients: &[String]) -> bool {
        self.accepted.is_some() && self.unaccepted(recipients).is_empty()
    }

    /// Record acceptance of all `recipients` ("I understand").
    pub fn accept(&mut self, recipients: &[String]) {
        let mut set = self.accepted.take().unwrap_or_default();
        for r in recipients {
            if !set.iter().any(|existing| existing == r) {
                set.push(r.clone());
            }
        }
        set.sort();
        self.accepted = Some(set);
    }

    pub fn stored(&self) -> Option<Vec<String>> {
        self.accepted.clone()
    }
}

/// Join recipient names cleanly: `"OpenAI"`, `"OpenAI and Google"`,
/// `"OpenRouter, Google and OpenAI"`.
pub fn format_recipient_list(names: &[String]) -> String {
    match names.len() {
        0 => String::new(),
        1 => names[0].clone(),
        n => format!("{} and {}", names[..n - 1].join(", "), names[n - 1]),
    }
}

/// Extra line shown when consent already existed and new providers were added.
pub fn new_recipients_line(new_recipients: &[String]) -> Option<String> {
    if new_recipients.is_empty() {
        None
    } else {
        Some(format!(
            "New since you last agreed: {}.",
            format_recipient_list(new_recipients)
        ))
    }
}

/// First-run / disclosure body copy in plain words (`Disclosure.firstRun`).
pub fn disclosure_body(recipients: &[String], voice_local: bool, memory_on: bool) -> String {
    const MEMORY_SENT: &str =
        "Memory is on: your requests also carry a short list of your recent tasks and stated preferences.";
    const MEMORY_LOCAL: &str = "Memory is on: your recent tasks and stated preferences stay on this PC.";

    if recipients.is_empty() {
        let base = "Freefall reads your screen, your voice and the text of the app you are using on this PC only, while it is running.";
        return if memory_on {
            format!("{base} {MEMORY_LOCAL}")
        } else {
            base.to_string()
        };
    }
    let list = format_recipient_list(recipients);
    let base = if voice_local {
        format!(
            "Freefall sends your screen and the text of the app you are using to {list}, while it is running. Your voice stays on this PC."
        )
    } else {
        format!(
            "Freefall sends your screen, your voice and the text of the app you are using to {list}, while it is running."
        )
    };
    if memory_on {
        format!("{base} {MEMORY_SENT}")
    } else {
        base
    }
}

/// Short live disclosure line for the Windows system tray tooltip:
/// `"Screen -> OpenAI"` while active, or `"Shared with OpenAI when you ask"` while idle.
pub fn tray_disclosure_line(
    capture: CaptureMode,
    target_app: Option<&str>,
    recipients: &[String],
    active: bool,
) -> String {
    let app = target_app.map(str::trim).filter(|s| !s.is_empty());
    if capture == CaptureMode::App && app.is_none() {
        return "Private: no app picked".to_string();
    }
    if recipients.is_empty() {
        return "Stays on this PC".to_string();
    }
    if !active {
        return format!("Shared with {} when you ask", format_recipient_list(recipients));
    }
    let scope = match capture {
        CaptureMode::Screen => "Screen",
        CaptureMode::App => app.unwrap_or("App"),
    };
    format!("{scope} -> {}", recipients.join(", "))
}

/// Full tray tooltip string (fits well inside Win32 `NOTIFYICONDATAW.szTip[128]`).
pub fn tray_tooltip(
    connected: bool,
    capture: CaptureMode,
    target_app: Option<&str>,
    recipients: &[String],
    active: bool,
    talk_shortcut: &str,
) -> String {
    if connected {
        let line = tray_disclosure_line(capture, target_app, recipients, active);
        format!("{line} | Hold {talk_shortcut} to talk")
    } else {
        format!("Freefall: hold {talk_shortcut} to talk. Not sending anything.")
    }
}

/// Full indicator sentence shown in the Popover `sending` row and Disclosure sheet.
pub fn sending_indicator(
    capture: CaptureMode,
    target_app: Option<&str>,
    recipients: &[String],
    active: bool,
    voice_local: bool,
) -> String {
    let stays = if voice_local {
        "; your voice stays on this PC"
    } else {
        ""
    };
    match capture {
        CaptureMode::Screen => {
            if recipients.is_empty() {
                return "Your screen, voice and app text stay on this PC".to_string();
            }
            let list = format_recipient_list(recipients);
            if voice_local {
                if active {
                    format!("Sending your screen and app text to {list}{stays}")
                } else {
                    format!("Shared with {list} when you ask: your screen and app text{stays}")
                }
            } else if active {
                format!("Sending your screen, voice and app text to {list}")
            } else {
                format!("Shared with {list} when you ask: your screen, voice and app text")
            }
        }
        CaptureMode::App => {
            let Some(app) = target_app.map(str::trim).filter(|s| !s.is_empty()) else {
                return "Private mode: pick an app to share in Settings".to_string();
            };
            if recipients.is_empty() {
                return format!("Private: only {app}, and it stays on this PC");
            }
            let list = format_recipient_list(recipients);
            if active {
                format!("Private: sending only {app} to {list}{stays}")
            } else {
                format!("Private: {app} only, shared with {list} when you ask{stays}")
            }
        }
    }
}

/// Interactive state for the `480 × 250` Disclosure modal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisclosureState {
    pub recipients: Vec<String>,
    pub new_recipients: Vec<String>,
    pub voice_local: bool,
    pub memory_on: bool,
    pub capture_mode: CaptureMode,
    pub private_app: String,
    pub available_apps: Vec<String>,
    pub picker_open: bool,
    pub consent: DisclosureConsent,
}

impl Default for DisclosureState {
    fn default() -> Self {
        Self {
            recipients: vec!["OpenAI".to_string()],
            new_recipients: Vec::new(),
            voice_local: false,
            memory_on: false,
            capture_mode: CaptureMode::Screen,
            private_app: String::new(),
            available_apps: vec![
                "Microsoft Edge".to_string(),
                "Notepad".to_string(),
                "Visual Studio Code".to_string(),
                "Windows Terminal".to_string(),
            ],
            picker_open: false,
            consent: DisclosureConsent::new(),
        }
    }
}

impl DisclosureState {
    pub fn disclosure_text(&self) -> String {
        disclosure_body(&self.recipients, self.voice_local, self.memory_on)
    }

    pub fn new_line(&self) -> Option<String> {
        new_recipients_line(&self.new_recipients)
    }

    pub fn sending_text(&self) -> String {
        sending_indicator(
            self.capture_mode,
            if self.private_app.trim().is_empty() {
                None
            } else {
                Some(self.private_app.as_str())
            },
            &self.recipients,
            false,
            self.voice_local,
        )
    }

    /// True when the user can click `"I understand"`: whole-screen mode is always
    /// ready, while Private mode requires a non-empty app selection first.
    pub fn can_accept(&self) -> bool {
        self.capture_mode == CaptureMode::Screen || !self.private_app.trim().is_empty()
    }

    /// Apply `"I understand"`; returns `true` if accepted, `false` if blocked by missing Private app.
    pub fn accept(&mut self) -> bool {
        if !self.can_accept() {
            return false;
        }
        self.consent.accept(&self.recipients);
        self.new_recipients.clear();
        self.picker_open = false;
        true
    }

    /// Toggle between Whole Screen and Private mode.
    pub fn toggle_capture_mode(&mut self) {
        self.capture_mode = match self.capture_mode {
            CaptureMode::Screen => CaptureMode::App,
            CaptureMode::App => CaptureMode::Screen,
        };
        self.picker_open = false;
    }

    /// Apply a user [`DisclosureAction`] directly to state; returns `true` if accepted.
    pub fn apply(&mut self, action: &DisclosureAction) -> bool {
        match action {
            DisclosureAction::Accept => self.accept(),
            DisclosureAction::Cancel => {
                self.picker_open = false;
                false
            }
            DisclosureAction::ToggleCaptureMode => {
                self.toggle_capture_mode();
                false
            }
            DisclosureAction::ToggleAppPicker => {
                self.picker_open = !self.picker_open;
                false
            }
            DisclosureAction::SelectApp(app) => {
                self.private_app = app.clone();
                self.picker_open = false;
                false
            }
        }
    }
}

/// Actions emitted by clicking inside [`DisclosureView`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DisclosureAction {
    Accept,
    Cancel,
    ToggleCaptureMode,
    ToggleAppPicker,
    SelectApp(String),
}

/// Layout + hit-test result produced by rendering [`DisclosureView`].
#[derive(Debug, Clone)]
pub struct DisclosureLayout {
    pub width: f32,
    pub height: f32,
    pub hits: HitList<DisclosureAction>,
}

impl DisclosureLayout {
    pub fn hit_test(&self, pt: Point) -> Option<DisclosureAction> {
        self.hits.hit_test(pt)
    }
}

/// Renderer for the `480 × 250` Disclosure modal.
pub struct DisclosureView;

impl DisclosureView {
    pub fn render(
        state: &DisclosureState,
        theme: ThemeMode,
        scale: f32,
        hover: Option<Point>,
    ) -> (Canvas, DisclosureLayout) {
        let p = Palette::for_mode(theme);
        let mut canvas = Canvas::new(DISCLOSURE_WIDTH, DISCLOSURE_HEIGHT, scale);
        let mut hits = HitList::new();

        // Rounded window surface with crisp hairline border.
        let frame = Rect::new(0.0, 0.0, DISCLOSURE_WIDTH, DISCLOSURE_HEIGHT);
        canvas.clear(p.surface);
        canvas.stroke_rounded_rect(frame, Radius::WINDOW, 0.5, p.hairline);

        let x = DISCLOSURE_PADDING;
        let content_w = DISCLOSURE_WIDTH - 2.0 * DISCLOSURE_PADDING;
        let mut y = 24.0;

        // Header: DropMark(28) + "What leaves your computer"
        canvas.draw_drop_mark(x, y, 28.0, &p, BuddyState::Idle);
        canvas.draw_text_vcenter(x + 38.0, y, 28.0, DISCLOSURE_HEADING, TypeScale::TITLE, p.ink);
        y += 28.0 + 14.0;

        // Plain-words body paragraph.
        let body = state.disclosure_text();
        let body_h = canvas.draw_wrapped_text(Point::new(x, y), content_w, 4, &body, TypeScale::BODY, p.ink);
        y += body_h;

        // Optional "New since you last agreed: …" line.
        if let Some(new_line) = state.new_line() {
            y += 4.0;
            let nh = canvas.draw_wrapped_text(Point::new(x, y), content_w, 2, &new_line, TypeScale::LABEL, p.ink);
            y += nh + 8.0;
        } else {
            y += 10.0;
        }

        // Capture mode controls / hint.
        let mut picker_rect: Option<Rect> = None;
        match state.capture_mode {
            CaptureMode::Screen => {
                let hh = canvas.draw_wrapped_text(
                    Point::new(x, y),
                    content_w,
                    2,
                    PRIVATE_MODE_HINT,
                    TypeScale::CALLOUT,
                    p.ink2,
                );
                y += hh + 12.0;
            }
            CaptureMode::App => {
                let label_w = Canvas::measure_text("App to share", TypeScale::CALLOUT);
                canvas.draw_text_vcenter(x, y, 26.0, "App to share", TypeScale::CALLOUT, p.ink2);
                let pr = Rect::new(x + label_w + 10.0, y, 200.0, 26.0);
                let (display, is_placeholder) = if state.private_app.trim().is_empty() {
                    ("Pick an app", true)
                } else {
                    (state.private_app.as_str(), false)
                };
                draw_dropdown_field(&mut canvas, pr, display, is_placeholder, state.picker_open, &p);
                hits.push(pr, DisclosureAction::ToggleAppPicker);
                picker_rect = Some(pr);
                y += 26.0 + 6.0;

                let sh = canvas.draw_wrapped_text(
                    Point::new(x, y),
                    content_w,
                    2,
                    &state.sending_text(),
                    TypeScale::CALLOUT,
                    p.ink2,
                );
                y += sh + 10.0;
            }
        }

        // Action row pinned cleanly inside the 250px sheet.
        let btn_y = y.min(DISCLOSURE_HEIGHT - 24.0 - 28.0);
        let accept_w = (Canvas::measure_text("I understand", TypeScale::BUTTON) + 28.0).max(108.0);
        let accept_rect = Rect::new(x, btn_y, accept_w, 28.0);
        let can_accept = state.can_accept();
        let accept_hover = hover.is_some_and(|pt| accept_rect.contains_point(pt));
        draw_primary_button(
            &mut canvas,
            accept_rect,
            "I understand",
            &p,
            can_accept,
            accept_hover,
            false,
        );
        if can_accept {
            hits.push(accept_rect, DisclosureAction::Accept);
        }

        let toggle_label = match state.capture_mode {
            CaptureMode::Screen => "Use Private mode instead",
            CaptureMode::App => "Share the whole screen",
        };
        let toggle_w = Canvas::measure_text(toggle_label, TypeScale::CALLOUT) + 12.0;
        let toggle_rect = Rect::new(accept_rect.max_x() + 12.0, btn_y, toggle_w, 28.0);
        let toggle_hover = hover.is_some_and(|pt| toggle_rect.contains_point(pt));
        draw_link_button(&mut canvas, toggle_rect, toggle_label, p.ink2, toggle_hover, false);
        hits.push(toggle_rect, DisclosureAction::ToggleCaptureMode);

        let cancel_w = Canvas::measure_text("Cancel", TypeScale::CALLOUT) + 12.0;
        let cancel_rect = Rect::new(DISCLOSURE_WIDTH - DISCLOSURE_PADDING - cancel_w, btn_y, cancel_w, 28.0);
        let cancel_hover = hover.is_some_and(|pt| cancel_rect.contains_point(pt));
        draw_link_button(&mut canvas, cancel_rect, "Cancel", p.ink2, cancel_hover, false);
        hits.push(cancel_rect, DisclosureAction::Cancel);

        // Render open dropdown menu on top so its hit targets win cleanly.
        if state.picker_open
            && let Some(pr) = picker_rect
            && !state.available_apps.is_empty()
        {
            let row_h = 24.0;
            let visible = state.available_apps.len().min(4);
            let menu_h = visible as f32 * row_h + 8.0;
            let menu_y = (pr.max_y() + 4.0).min(DISCLOSURE_HEIGHT - menu_h - 6.0);
            let menu_rect = Rect::new(pr.x, menu_y, pr.w, menu_h);
            draw_card(
                &mut canvas,
                menu_rect,
                Radius::FIELD,
                p.surface,
                Some((p.hairline_strong, 0.8)),
            );
            for (i, app) in state.available_apps.iter().take(visible).enumerate() {
                let rr = Rect::new(
                    menu_rect.x + 4.0,
                    menu_rect.y + 4.0 + i as f32 * row_h,
                    menu_rect.w - 8.0,
                    row_h,
                );
                let selected = state.private_app == *app;
                if selected || hover.is_some_and(|pt| rr.contains_point(pt)) {
                    canvas.fill_rounded_rect(rr, 5.0, p.canopy_soft);
                }
                canvas.draw_text_vcenter(rr.x + 8.0, rr.y, rr.h, app, TypeScale::CALLOUT, p.ink);
                hits.push(rr, DisclosureAction::SelectApp(app.clone()));
            }
        }

        (
            canvas,
            DisclosureLayout {
                width: DISCLOSURE_WIDTH,
                height: DISCLOSURE_HEIGHT,
                hits,
            },
        )
    }
}

/// Realistic sample fixture showing a new recipient added after prior consent.
pub fn sample_disclosure_state() -> DisclosureState {
    let mut consent = DisclosureConsent::new();
    consent.accept(&["OpenAI".to_string()]);
    DisclosureState {
        recipients: vec!["OpenAI".to_string(), "Google".to_string()],
        new_recipients: vec!["Google".to_string()],
        voice_local: false,
        memory_on: false,
        capture_mode: CaptureMode::Screen,
        private_app: String::new(),
        available_apps: vec![
            "Microsoft Edge".to_string(),
            "Notepad".to_string(),
            "Visual Studio Code".to_string(),
            "Windows Terminal".to_string(),
        ],
        picker_open: false,
        consent,
    }
}

/// Render the `480 × 250` Disclosure modal (at `2×` HiDPI scale) as PNG bytes.
pub fn render_disclosure_shot(theme: ThemeMode) -> Vec<u8> {
    let state = sample_disclosure_state();
    let (canvas, _) = DisclosureView::render(&state, theme, 2.0, None);
    canvas.encode_png()
}
