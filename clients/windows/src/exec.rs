//! The executor decisions the Windows session makes around the OS calls,
//! wired into `win::input` and `win::capture`. OS-neutral and tested on any
//! OS; every Windows API call stays in `win`.
//!
//! - `open "<target>"`: [`run_open`] resolves through `open_target::plan_open`
//!   (Guide refusal, Private-mode rules, `SW_SHOWNOACTIVATE` in Background) and
//!   shapes `observed` like the Mac `Executor` (`via: workspace`, `open`,
//!   `opened_app` in Drive).
//! - `copy X Y W H`: [`run_copy`] decodes `cmd.image` (base64 PNG, 12 MiB cap),
//!   then `frame::copy_picture` (`via: clipboard`, `copy_failed`).
//! - Every posted key: [`refused_input`] applies `hooks::refused_chord` and
//!   `hooks::modified_type_refused` with what is already held.
//! - Background `press ctrl+a` then `type`: [`SelectAllFlow`] routes to the
//!   verified select-all and replace (`background::verify_select_all`,
//!   `background::replace_selection`); the token never outlives the next command.
//! - `SecureFieldMask` Layer 1: [`classify_focus`] turns what UI Automation
//!   said about the focused element into a `FocusProbe`.

use std::sync::{Mutex, OnceLock};

use freefall_client_core::plan::PlannedEvent;
use freefall_client_core::privacy::TargetBinding;
use freefall_client_core::protocol::{CommandImage, Mode};
use freefall_client_core::serde_json::{Value, json};

use crate::background::{self, ClickWindowInput, OffTargetReport, OwnWindowSnapshot, SelectAllTracker, SelectedAll};
use crate::frame;
use crate::hooks;
use crate::keys;
use crate::open_target::{self, AppEntry, BoundTarget, KnownFolders, OpenError, OpenPlan, OpenTarget, ShowWindow};
use crate::secure_mask::FocusProbe;

// ---------------------------------------------------------------------------
// open "<target>"
// ---------------------------------------------------------------------------

/// Resolve, apply mode and Private-mode policy, and (in Background or Drive)
/// launch through `launch`, which returns the opened app's display name.
/// Errors are the wire codes (`open_not_found`, `off_target_app`, ...).
pub fn run_open(
    raw: &str,
    mode: Mode,
    bound: Option<&BoundTarget>,
    known: &KnownFolders,
    is_plain_folder: &dyn Fn(&str) -> bool,
    catalog: &[AppEntry],
    launch: impl FnOnce(&OpenTarget, ShowWindow) -> Result<Option<String>, String>,
) -> Result<Value, String> {
    match open_target::plan_open(raw, mode, bound, known, is_plain_folder, catalog) {
        Err(e) => Err(e.wire_error()),
        Ok(OpenPlan::DryRun { kind, .. }) => Ok(json!({ "via": "dry-run", "planned": ["open"], "open": kind })),
        Ok(OpenPlan::Launch { target, kind, show }) => {
            let is_app = matches!(target, OpenTarget::App { .. });
            let opened = launch(&target, show).map_err(|e| OpenError::Failed(e).wire_error())?;
            let mut observed = json!({ "via": "workspace", "open": kind });
            // As on the Mac: only Drive brings the app forward, so only Drive
            // names what came forward.
            if mode == Mode::Drive
                && is_app
                && let Some(name) = opened.filter(|n| !n.trim().is_empty())
            {
                observed["opened_app"] = json!(name);
            }
            Ok(observed)
        }
    }
}

/// The Private-mode bound target for `open`: its executable (empty when not
/// found) and whether that executable is a browser registered for both
/// `http` and `https`.
pub fn bound_target(name: &str, exe_path: Option<String>, is_browser: &dyn Fn(&str) -> bool) -> BoundTarget {
    let exe_path = exe_path.unwrap_or_default();
    let is_registered_browser = !exe_path.trim().is_empty() && is_browser(&exe_path);
    BoundTarget {
        name: name.to_string(),
        exe_path,
        app_id: None,
        is_registered_browser,
    }
}

// ---------------------------------------------------------------------------
// copy X Y W H
// ---------------------------------------------------------------------------

/// `copy` in an acting mode: decode the brain's base64 PNG (refused past
/// 12 MiB or without the PNG signature), then write it with `write`.
pub fn run_copy(
    image: &CommandImage,
    mode: Mode,
    write: impl FnOnce(&[u8]) -> Result<(), String>,
) -> Result<Value, String> {
    if mode == Mode::Guide {
        return Err(open_target::GUIDE_REFUSAL.into());
    }
    let png = frame::decode_base64_png(&image.png)?;
    let res = frame::copy_picture(mode, Some(&png), write);
    match res.error {
        Some(e) => Err(e),
        None if mode == Mode::DryRun => Ok(json!({ "via": res.via, "planned": ["copy"] })),
        None => Ok(json!({ "via": res.via })),
    }
}

/// Drive + Private pre-flight check (spec §8.4):
/// 1. Build front-to-back `click_stack` with Freefall's `OwnWindows` snapshot.
/// 2. Check `off_target` for clicks/drags/scrolls and bare pointer moves, returning
///    a privacy-separated [`OffTargetReport`] (third-party app names stay in
///    `local_note` and NEVER appear in `wire_error`).
/// 3. Verify keyboard input requires the bound target to own the foreground.
#[allow(clippy::too_many_arguments)]
pub fn check_drive_private(
    events: &[PlannedEvent],
    windows: &[ClickWindowInput],
    target: TargetBinding,
    target_name: &str,
    own_pid: u32,
    own: &OwnWindowSnapshot,
    cursor: (f64, f64),
    keys_on_target: bool,
) -> Result<(), OffTargetReport> {
    let stack = background::click_stack(windows, target, own_pid, own);
    if let Some(hit) = background::off_target(events, &stack, cursor) {
        return Err(background::off_target_report(target_name, hit.blocker.as_ref()));
    }
    for e in events {
        if let PlannedEvent::MouseMove { x, y } = *e {
            let top = background::hit_test(&stack, x, y);
            if !top.is_some_and(|w| w.is_target) {
                return Err(background::off_target_report(target_name, top));
            }
        }
    }
    let on_target = |x: f64, y: f64| background::hit_test(&stack, x, y).is_some_and(|w| w.is_target);
    keys::require_on_target(events, cursor, &on_target, keys_on_target).map_err(|wire_error| OffTargetReport {
        wire_error,
        local_note: None,
    })
}

/// True when `events` will inject keyboard characters/key-downs (so Private
/// Drive needs the bound target in the foreground before posting).
pub fn has_key_input(events: &[PlannedEvent]) -> bool {
    events
        .iter()
        .any(|e| matches!(e, PlannedEvent::KeyDown { .. } | PlannedEvent::Unicode { .. }))
}

// ---------------------------------------------------------------------------
// Refused chords before every posted key
// ---------------------------------------------------------------------------

fn is_button(name: &str) -> bool {
    name.starts_with("mouse_")
}

/// Walk `events` with what the agent already holds (`held`, as
/// `Held::names`): a key going down that completes a session chord
/// (Ctrl+Alt+Del, Win+L, Ctrl+Shift+Esc), or with `app_only` an app-leaving
/// shortcut (Win, Alt+Tab, Win+D, ...), is refused before anything is posted;
/// so is typed text while Ctrl or Win is down. Nothing in `events` is sent
/// when this fails.
pub fn refused_input(events: &[PlannedEvent], held: &[String], app_only: bool) -> Result<(), String> {
    let mut down: Vec<String> = held.iter().filter(|k| !is_button(k)).cloned().collect();
    for e in events {
        match e {
            PlannedEvent::KeyDown { key } => {
                if !down.iter().any(|k| k.eq_ignore_ascii_case(key)) {
                    down.push(key.clone());
                }
                if let Some(why) = hooks::refused_chord(&down, app_only) {
                    return Err(why.into());
                }
            }
            PlannedEvent::KeyUp { key } => down.retain(|k| !k.eq_ignore_ascii_case(key)),
            PlannedEvent::Unicode { .. } => {
                if let Some(why) = hooks::modified_type_refused(&down) {
                    return Err(why.into());
                }
            }
            _ => {}
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Verified Background select-all + replace
// ---------------------------------------------------------------------------

/// What a Background post does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackgroundRoute {
    /// `press ctrl+a` with nothing held: select the focused field's whole text
    /// and read the selection back (`via: ax-select-all`).
    SelectAll,
    /// The `type` right after a verified select-all: replace that text in
    /// place, never append.
    Replace { token: SelectedAll, text: String },
    /// Anything else: window messages to the target.
    Messages,
}

/// The keys of a plain `press` (every key down, then every key up), or None.
pub fn pressed_keys(events: &[PlannedEvent]) -> Option<Vec<String>> {
    let downs: Vec<String> = events
        .iter()
        .filter_map(|e| match e {
            PlannedEvent::KeyDown { key } => Some(key.clone()),
            _ => None,
        })
        .collect();
    let ups = events
        .iter()
        .filter(|e| matches!(e, PlannedEvent::KeyUp { .. }))
        .count();
    let only_keys = events
        .iter()
        .all(|e| matches!(e, PlannedEvent::KeyDown { .. } | PlannedEvent::KeyUp { .. }));
    (only_keys && !downs.is_empty() && ups == downs.len()).then_some(downs)
}

/// The text of a plain `type` line (text, with typing pauses), or None.
pub fn typed_text(events: &[PlannedEvent]) -> Option<String> {
    let mut text = String::new();
    for e in events {
        match e {
            PlannedEvent::Unicode { text: t } => text.push_str(t),
            PlannedEvent::Sleep { .. } => {}
            _ => return None,
        }
    }
    (!text.is_empty()).then_some(text)
}

/// One-shot `SelectedAll` across commands: [`SelectAllFlow::begin_command`]
/// at the start of every command moves an armed token into that command
/// alone, so it serves only the command right after the select-all.
#[derive(Debug, Default)]
pub struct SelectAllFlow {
    tracker: SelectAllTracker,
    current: Option<SelectedAll>,
}

impl SelectAllFlow {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn begin_command(&mut self) {
        self.current = self.tracker.take_for_next_command();
    }

    /// Decide this Background post. The current token is consumed either way.
    pub fn route(&mut self, events: &[PlannedEvent], held_empty: bool) -> BackgroundRoute {
        let token = self.current.take();
        if pressed_keys(events).is_some_and(|keys| background::is_select_all(&keys, held_empty)) {
            return BackgroundRoute::SelectAll;
        }
        match (token, typed_text(events)) {
            (Some(token), Some(text)) => BackgroundRoute::Replace { token, text },
            _ => BackgroundRoute::Messages,
        }
    }

    /// After a verified select-all: valid for the next command only.
    pub fn arm(&mut self, token: SelectedAll) {
        self.tracker.arm(token);
    }

    /// A stop, takeover or release: forget any selection.
    pub fn clear(&mut self) {
        self.tracker.clear();
        self.current = None;
    }

    pub fn is_armed(&self) -> bool {
        self.tracker.is_armed() || self.current.is_some()
    }
}

// ---------------------------------------------------------------------------
// SecureFieldMask Layer 1: the focused element
// ---------------------------------------------------------------------------

/// UIA_DocumentControlTypeId.
pub const DOCUMENT_CONTROL_TYPE: i32 = 50030;

/// What UI Automation said about the focused element.
#[derive(Debug, Clone, PartialEq)]
pub struct FocusedInfo {
    pub pid: u32,
    /// `UIA_IsPasswordPropertyId`; None when it could not be read.
    pub is_password: Option<bool>,
    pub control_type: i32,
    /// `UIA_FrameworkIdPropertyId` ("Chrome", "Gecko", "Win32", ...).
    pub framework: String,
    /// Bounding rectangle, global physical pixels.
    pub rect: [f64; 4],
    /// Identifies the page for the web-area cache (e.g. a runtime-id hash).
    pub page_id: u64,
}

/// Why UI Automation could not name the focused element.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusError {
    /// `E_ACCESSDENIED` / UIPI: an elevated window has focus.
    Denied,
    /// `UIA_E_TIMEOUT`: the focused app did not answer in time.
    Timeout,
    /// Anything else (element gone, provider error).
    Other,
}

/// HRESULTs UI Automation reports for [`FocusError`].
pub fn focus_error(hresult: i32) -> FocusError {
    match hresult as u32 {
        0x8007_0005 => FocusError::Denied,  // E_ACCESSDENIED
        0x8013_1505 => FocusError::Timeout, // UIA_E_TIMEOUT
        _ => FocusError::Other,
    }
}

fn is_browser_framework(framework: &str) -> bool {
    matches!(
        framework.to_ascii_lowercase().as_str(),
        "chrome" | "gecko" | "webkit" | "microsoftedge" | "webview2"
    )
}

/// Layer 1, fail closed. `private_pid` is the bound app in Private mode
/// (focus in another app is not in its frame); `foreground_pid` is the owner
/// of the foreground window, when Windows names one.
pub fn classify_focus(
    focused: Result<Option<FocusedInfo>, FocusError>,
    private_pid: Option<u32>,
    foreground_pid: Option<u32>,
) -> FocusProbe {
    if let Some(pid) = private_pid
        && foreground_pid != Some(pid)
    {
        // Another app (or nothing) has focus: none of its pixels are in a
        // Private frame. The bound app's own fields are blacked out by Layer 2.
        return FocusProbe::Safe;
    }
    let info = match focused {
        Err(FocusError::Denied) => return FocusProbe::AccessDenied,
        Err(FocusError::Timeout) => return FocusProbe::Timeout,
        // Empty desktop with no foreground window: UIA GetFocusedElement returns
        // E_FAIL / UIA_E_ELEMENTNOTAVAILABLE rather than a focused password field.
        Err(FocusError::Other) if foreground_pid.is_none() => return FocusProbe::None,
        Err(FocusError::Other) => return FocusProbe::Unknown,
        Ok(None) => return FocusProbe::None,
        Ok(Some(info)) => info,
    };
    if let Some(pid) = private_pid
        && info.pid != pid
    {
        return FocusProbe::Safe;
    }
    match info.is_password {
        None => FocusProbe::Unknown,
        Some(true) => FocusProbe::Password { rect: Some(info.rect) },
        Some(false) if info.control_type == DOCUMENT_CONTROL_TYPE && is_browser_framework(&info.framework) => {
            FocusProbe::WebArea { page_id: info.page_id }
        }
        Some(false) => FocusProbe::Safe,
    }
}

// ---------------------------------------------------------------------------
// Password rects for the drawing board
// ---------------------------------------------------------------------------

fn known_rects() -> &'static Mutex<Vec<[f64; 4]>> {
    static RECTS: OnceLock<Mutex<Vec<[f64; 4]>>> = OnceLock::new();
    RECTS.get_or_init(|| Mutex::new(Vec::new()))
}

/// Capture publishes the password fields it blacked out (global physical
/// pixels) after every evaluated frame.
pub fn publish_password_rects(rects: &[[f64; 4]]) {
    if let Ok(mut known) = known_rects().lock() {
        known.clear();
        known.extend_from_slice(rects);
    }
}

/// The password fields last seen on screen, for `draw_secure_field`
/// (`DrawContext::secure_fields`). Empty until a frame was evaluated.
pub fn password_rects() -> Vec<[f64; 4]> {
    known_rects().lock().map(|r| r.clone()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::background::{TextFieldOps, TextRange};
    use freefall_client_core::lines::parse;
    use freefall_client_core::plan::{Mapping, plan};
    use freefall_client_core::privacy::TargetBinding;

    const M: Mapping = Mapping {
        region: [0.0, 0.0, 100.0, 100.0],
        frame: [100, 100],
    };

    fn ev(line: &str) -> Vec<PlannedEvent> {
        plan(&parse(line).unwrap(), &M).unwrap()
    }

    fn folders() -> KnownFolders {
        KnownFolders::from_profile(r"C:\Profiles\u", r"C:\Program Files", r"C:\Profiles\Public")
    }

    fn catalog() -> Vec<AppEntry> {
        vec![
            AppEntry {
                path: r"C:\Windows\System32\notepad.exe".into(),
                exe_stem: "notepad".into(),
                display_name: Some("Notepad".into()),
                app_id: None,
                reg_key: Some("notepad.exe".into()),
                source: open_target::AppSource::RunningProcess,
            },
            AppEntry {
                path: r"C:\Program Files\Google\Chrome\Application\chrome.exe".into(),
                exe_stem: "chrome".into(),
                display_name: Some("Google Chrome".into()),
                app_id: None,
                reg_key: Some("chrome.exe".into()),
                source: open_target::AppSource::RegistryAppPath,
            },
        ]
    }

    fn open(
        raw: &str,
        mode: Mode,
        bound: Option<&BoundTarget>,
    ) -> (Result<Value, String>, Vec<(OpenTarget, ShowWindow)>) {
        let mut launched = Vec::new();
        let res = run_open(
            raw,
            mode,
            bound,
            &folders(),
            &|p| p.ends_with("Documents"),
            &catalog(),
            |t, s| {
                launched.push((t.clone(), s));
                Ok(Some("Notepad".into()))
            },
        );
        (res, launched)
    }

    #[test]
    fn open_launches_without_focus_in_background_and_names_the_app_in_drive() {
        let (res, launched) = open("Notepad", Mode::Background, None);
        assert_eq!(res.unwrap(), json!({"via": "workspace", "open": "app"}));
        assert_eq!(launched[0].1, ShowWindow::NoActivate, "SW_SHOWNOACTIVATE");
        let (res, launched) = open("Notepad", Mode::Drive, None);
        assert_eq!(
            res.unwrap(),
            json!({"via": "workspace", "open": "app", "opened_app": "Notepad"})
        );
        assert_eq!(launched[0].1, ShowWindow::Normal);
        let (res, launched) = open("Notepad", Mode::DryRun, None);
        assert_eq!(
            res.unwrap(),
            json!({"via": "dry-run", "planned": ["open"], "open": "app"})
        );
        assert!(launched.is_empty(), "dry-run launches nothing");
    }

    #[test]
    fn open_refuses_guide_bad_schemes_and_leaving_the_private_app() {
        assert!(
            open("Notepad", Mode::Guide, None)
                .0
                .unwrap_err()
                .starts_with("guide_mode")
        );
        assert_eq!(
            open("javascript:alert(1)", Mode::Drive, None).0.unwrap_err(),
            "open_scheme_refused"
        );
        assert_eq!(
            open("no such app at all", Mode::Drive, None).0.unwrap_err(),
            "open_not_found"
        );
        let notepad = bound_target("Notepad", Some(r"C:\Windows\System32\notepad.exe".into()), &|_| false);
        assert!(!notepad.is_registered_browser);
        for raw in ["chrome", "documents", "mailto:a@example.com", "https://example.com"] {
            let (res, launched) = open(raw, Mode::Background, Some(&notepad));
            assert_eq!(res.unwrap_err(), "off_target_app", "{raw}");
            assert!(launched.is_empty());
        }
        assert!(open("notepad", Mode::Background, Some(&notepad)).0.is_ok());
        // A bound browser opens links, in itself.
        let chrome = bound_target(
            "chrome",
            Some(r"C:\Program Files\Google\Chrome\Application\chrome.exe".into()),
            &|_| true,
        );
        let (res, launched) = open("https://example.com", Mode::Drive, Some(&chrome));
        assert_eq!(
            res.unwrap(),
            json!({"via": "workspace", "open": "url"}),
            "no opened_app for links"
        );
        assert!(matches!(&launched[0].0, OpenTarget::Link { browser: Some(b), .. } if b.ends_with("chrome.exe")));
        assert!(
            !bound_target("x", None, &|_| true).is_registered_browser,
            "no exe, no browser"
        );
    }

    #[test]
    fn a_failed_launch_is_open_failed() {
        let res = run_open(
            "Notepad",
            Mode::Drive,
            None,
            &folders(),
            &|_| false,
            &catalog(),
            |_, _| Err("open_failed".into()),
        );
        assert_eq!(res.unwrap_err(), "open_failed");
    }

    // 1x1 PNG.
    const PNG_B64: &str =
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

    #[test]
    fn copy_decodes_validates_and_writes_the_picture() {
        let image = |png: &str| CommandImage {
            png: png.into(),
            width: Some(1),
            height: Some(1),
        };
        let mut wrote = Vec::new();
        let res = run_copy(&image(PNG_B64), Mode::Background, |b| {
            wrote.extend_from_slice(b);
            Ok(())
        });
        assert_eq!(res.unwrap(), json!({"via": "clipboard"}));
        assert!(wrote.starts_with(&frame::PNG_MAGIC));
        assert_eq!(
            run_copy(&image(PNG_B64), Mode::DryRun, |_| panic!("dry-run never writes")).unwrap(),
            json!({"via": "dry-run", "planned": ["copy"]})
        );
        assert_eq!(
            run_copy(&image(PNG_B64), Mode::Drive, |_| Err("busy".into())).unwrap_err(),
            "copy_failed"
        );
        assert!(
            run_copy(&image(PNG_B64), Mode::Guide, |_| panic!("no write"))
                .unwrap_err()
                .starts_with("guide_mode")
        );
        // Not a PNG (base64 of "hello"), and not base64 at all.
        for bad in ["aGVsbG8=", "%%%"] {
            let err = run_copy(&image(bad), Mode::Drive, |_| panic!("no write")).unwrap_err();
            assert!(err.starts_with("bad_command"), "{bad}: {err}");
        }
    }

    #[test]
    fn session_chords_and_app_leaving_shortcuts_are_refused_before_posting() {
        let none: Vec<String> = Vec::new();
        assert!(refused_input(&ev("press ctrl+alt+delete"), &none, false).is_err());
        assert!(refused_input(&ev("press win+l"), &none, false).is_err());
        assert_eq!(
            refused_input(&ev("press ctrl+shift+esc"), &none, false).unwrap_err(),
            hooks::SESSION_CHORD_REFUSED
        );
        // Full-screen Drive may switch apps; Private Drive may not.
        assert!(refused_input(&ev("press alt+tab"), &none, false).is_ok());
        assert_eq!(
            refused_input(&ev("press alt+tab"), &none, true).unwrap_err(),
            hooks::APP_ONLY_CHORD_REFUSED
        );
        assert!(refused_input(&ev("press ctrl+c"), &none, true).is_ok());
        // A chord completed with keys already held (`hold control`, `hold alt`).
        let held = vec!["control".to_string(), "alt".to_string(), "mouse_left".to_string()];
        assert!(refused_input(&ev("press delete"), &held, false).is_err());
        // Typing with Ctrl held would fire shortcuts.
        assert_eq!(
            refused_input(&ev("type \"hi\""), &["control".to_string()], false).unwrap_err(),
            hooks::MODIFIED_TYPE_REFUSED
        );
        assert!(refused_input(&ev("type \"hi\""), &["shift".to_string()], false).is_ok());
        assert!(refused_input(&ev("type \"hi\""), &none, true).is_ok());
    }

    #[test]
    fn select_all_routes_once_and_only_to_the_next_type() {
        let mut flow = SelectAllFlow::new();
        flow.begin_command();
        assert_eq!(flow.route(&ev("press ctrl+a"), true), BackgroundRoute::SelectAll);
        assert_eq!(
            flow.route(&ev("press ctrl+a"), false),
            BackgroundRoute::Messages,
            "held keys"
        );
        let token = SelectedAll {
            pid: 1,
            start_time: 2,
            hwnd: 3,
            range: TextRange { start: 0, len: 5 },
            value_hash: 9,
        };
        flow.arm(token.clone());
        flow.begin_command();
        assert_eq!(
            flow.route(&ev("type \"new\""), true),
            BackgroundRoute::Replace {
                token: token.clone(),
                text: "new".into()
            }
        );
        flow.begin_command();
        assert_eq!(
            flow.route(&ev("type \"again\""), true),
            BackgroundRoute::Messages,
            "one shot"
        );
        // Any command in between ends it.
        flow.arm(token.clone());
        flow.begin_command(); // e.g. `click 1 1`
        assert_eq!(flow.route(&ev("click 1 1"), true), BackgroundRoute::Messages);
        flow.begin_command();
        assert_eq!(flow.route(&ev("type \"x\""), true), BackgroundRoute::Messages);
        // A command that never posts (`say`) still ends it.
        flow.arm(token.clone());
        flow.begin_command();
        flow.begin_command();
        assert!(!flow.is_armed());
        flow.arm(token);
        flow.clear();
        flow.begin_command();
        assert_eq!(
            flow.route(&ev("type \"x\""), true),
            BackgroundRoute::Messages,
            "cleared"
        );
    }

    #[test]
    fn plain_press_and_type_shapes() {
        assert_eq!(pressed_keys(&ev("press ctrl+a")), Some(vec!["ctrl".into(), "a".into()]));
        assert_eq!(pressed_keys(&ev("hold ctrl")), None, "down without up");
        assert_eq!(pressed_keys(&ev("click 1 1")), None);
        assert_eq!(typed_text(&ev("type \"a b\"")), Some("a b".into()));
        assert_eq!(typed_text(&ev("press a")), None);
    }

    /// The flow end to end with a scripted field: select-all, then replace.
    struct Field {
        value: String,
        sel: Option<TextRange>,
    }

    impl TextFieldOps for Field {
        fn is_secure(&self) -> bool {
            false
        }
        fn is_editable(&self) -> bool {
            true
        }
        fn matches_focus(&self, pid: u32, start_time: u64, hwnd: isize) -> bool {
            (pid, start_time, hwnd) == (7, 8, 42)
        }
        fn read_value(&self) -> Option<String> {
            Some(self.value.clone())
        }
        fn read_selection(&self) -> Option<TextRange> {
            self.sel
        }
        fn select_all(&mut self, len: usize) -> bool {
            self.sel = Some(TextRange { start: 0, len });
            true
        }
        fn set_selected_text(&mut self, text: &str) -> bool {
            self.value = text.into();
            self.sel = None;
            true
        }
        fn set_value(&mut self, _text: &str) -> bool {
            false
        }
    }

    #[test]
    fn verified_select_all_then_replace_never_appends() {
        let target = TargetBinding { pid: 7, start_time: 8 };
        let mut field = Field {
            value: "old text".into(),
            sel: None,
        };
        let mut flow = SelectAllFlow::new();
        flow.begin_command();
        assert_eq!(flow.route(&ev("press ctrl+a"), true), BackgroundRoute::SelectAll);
        let token = background::verify_select_all(target, 42, &mut field).unwrap();
        flow.arm(token);
        flow.begin_command();
        let BackgroundRoute::Replace { token, text } = flow.route(&ev("type \"new\""), true) else {
            panic!("replace expected");
        };
        let via = background::replace_selection(&token, &text, target, true, &mut field, 20, &mut |_| {}).unwrap();
        assert_eq!(via, "ax-insert");
        assert_eq!(field.value, "new", "replaced, not appended");
    }

    fn info(pid: u32, password: Option<bool>, control_type: i32, framework: &str) -> FocusedInfo {
        FocusedInfo {
            pid,
            is_password: password,
            control_type,
            framework: framework.into(),
            rect: [10.0, 10.0, 100.0, 20.0],
            page_id: 77,
        }
    }

    #[test]
    fn the_focused_element_is_classified_fail_closed() {
        let edit = 50004;
        assert_eq!(
            classify_focus(Ok(Some(info(5, Some(true), edit, "Win32"))), None, Some(5)),
            FocusProbe::Password {
                rect: Some([10.0, 10.0, 100.0, 20.0])
            }
        );
        assert_eq!(
            classify_focus(Ok(Some(info(5, Some(false), edit, "Win32"))), None, Some(5)),
            FocusProbe::Safe
        );
        assert_eq!(
            classify_focus(Ok(Some(info(5, None, edit, "Win32"))), None, Some(5)),
            FocusProbe::Unknown
        );
        assert_eq!(
            classify_focus(Err(FocusError::Denied), None, Some(5)),
            FocusProbe::AccessDenied
        );
        assert_eq!(
            classify_focus(Err(FocusError::Timeout), None, None),
            FocusProbe::Timeout
        );
        assert_eq!(classify_focus(Err(FocusError::Other), None, None), FocusProbe::Unknown);
        assert_eq!(classify_focus(Ok(None), None, None), FocusProbe::None);
        // A browser page with focus on the document itself needs the deep scan;
        // a Win32 document (Notepad's edit area) does not.
        assert_eq!(
            classify_focus(
                Ok(Some(info(5, Some(false), DOCUMENT_CONTROL_TYPE, "Chrome"))),
                None,
                Some(5)
            ),
            FocusProbe::WebArea { page_id: 77 }
        );
        assert_eq!(
            classify_focus(
                Ok(Some(info(5, Some(false), DOCUMENT_CONTROL_TYPE, "Win32"))),
                None,
                Some(5)
            ),
            FocusProbe::Safe
        );
        // Private mode: focus elsewhere is not in the frame, even when unreadable.
        assert_eq!(
            classify_focus(Err(FocusError::Denied), Some(9), Some(5)),
            FocusProbe::Safe
        );
        assert_eq!(
            classify_focus(Ok(Some(info(5, Some(true), edit, "Win32"))), Some(9), Some(9)),
            FocusProbe::Safe
        );
        assert_eq!(
            classify_focus(Err(FocusError::Denied), Some(9), Some(9)),
            FocusProbe::AccessDenied
        );
        assert!(matches!(
            classify_focus(Ok(Some(info(9, Some(true), edit, "Win32"))), Some(9), Some(9)),
            FocusProbe::Password { .. }
        ));
    }

    #[test]
    fn uia_hresults_map_to_focus_errors() {
        assert_eq!(focus_error(0x8007_0005_u32 as i32), FocusError::Denied);
        assert_eq!(focus_error(0x8013_1505_u32 as i32), FocusError::Timeout);
        assert_eq!(focus_error(0x8004_0201_u32 as i32), FocusError::Other);
    }

    #[test]
    fn password_rects_are_shared_with_the_drawing_board() {
        publish_password_rects(&[[1.0, 2.0, 3.0, 4.0]]);
        assert_eq!(password_rects(), vec![[1.0, 2.0, 3.0, 4.0]]);
        publish_password_rects(&[]);
        assert!(password_rects().is_empty());
    }

    #[test]
    fn drive_private_click_stack_respects_own_windows_and_hides_third_party_names() {
        let target = TargetBinding {
            pid: 100,
            start_time: 10,
        };
        let own_pid = 999;
        let mut own = OwnWindowSnapshot::default();
        own.click_through.insert(500);
        own.taking_clicks.push([10.0, 10.0, 20.0, 20.0]); // confirm pill

        let windows = vec![
            // Freefall's transparent overlay covers the whole screen — must be skipped.
            ClickWindowInput {
                hwnd: 500,
                pid: own_pid,
                start_time: Some(1),
                rect: [0.0, 0.0, 1000.0, 1000.0],
                visible: true,
                cloaked: false,
                iconic: false,
                alpha: 255,
                owner_name: Some("Freefall".into()),
            },
            // Third-party password manager sits over the right half of the target.
            ClickWindowInput {
                hwnd: 200,
                pid: 200,
                start_time: Some(20),
                rect: [60.0, 0.0, 100.0, 100.0],
                visible: true,
                cloaked: false,
                iconic: false,
                alpha: 255,
                owner_name: Some("SecretVault".into()),
            },
            // Bound target covers [0, 0, 100, 100].
            ClickWindowInput {
                hwnd: 100,
                pid: target.pid,
                start_time: Some(target.start_time),
                rect: [0.0, 0.0, 100.0, 100.0],
                visible: true,
                cloaked: false,
                iconic: false,
                alpha: 255,
                owner_name: Some("Notepad".into()),
            },
        ];

        // Clear target region (35, 50) passes through click-through overlay.
        assert!(
            check_drive_private(
                &ev("click 35 50"),
                &windows,
                target,
                "Notepad",
                own_pid,
                &own,
                (35.0, 50.0),
                true
            )
            .is_ok()
        );
        // Confirm pill rect (15, 15) blocks clicks even though target is underneath.
        let pill = check_drive_private(
            &ev("click 15 15"),
            &windows,
            target,
            "Notepad",
            own_pid,
            &own,
            (15.0, 15.0),
            true,
        )
        .unwrap_err();
        assert_eq!(pill.wire_error, "off_target_window: blocked by another app's window");
        assert_eq!(pill.local_note.as_deref(), Some("Blocked by Freefall"));

        // Third-party window (75, 50) blocks clicks and NEVER leaks "SecretVault" on the wire.
        let other = check_drive_private(
            &ev("click 75 50"),
            &windows,
            target,
            "Notepad",
            own_pid,
            &own,
            (75.0, 50.0),
            true,
        )
        .unwrap_err();
        assert_eq!(other.wire_error, "off_target_window: blocked by another app's window");
        assert!(!other.wire_error.contains("SecretVault"));
        assert_eq!(other.local_note.as_deref(), Some("Blocked by SecretVault"));

        // Bare move onto third-party window is also refused without leaking its name.
        let moved = check_drive_private(
            &ev("move 75 50"),
            &windows,
            target,
            "Notepad",
            own_pid,
            &own,
            (35.0, 50.0),
            true,
        )
        .unwrap_err();
        assert!(!moved.wire_error.contains("SecretVault"));
        assert!(moved.wire_error.starts_with("off_target_window"));

        // Standalone button release is ALWAYS allowed, even when cursor is off-target.
        assert!(
            check_drive_private(
                &ev("release mouse"),
                &windows,
                target,
                "Notepad",
                own_pid,
                &own,
                (75.0, 50.0),
                false
            )
            .is_ok()
        );

        // Typing requires target in front.
        assert!(has_key_input(&ev("type \"hi\"")));
        assert!(!has_key_input(&ev("click 35 50")));
        let not_front = check_drive_private(
            &ev("type \"hi\""),
            &windows,
            target,
            "Notepad",
            own_pid,
            &own,
            (35.0, 50.0),
            false,
        )
        .unwrap_err();
        assert!(not_front.wire_error.starts_with("off_target_window"));
    }
}
