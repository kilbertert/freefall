//! Input. Background mode: verified `press ctrl+a` → next `type` in-place
//! replacement (`background::verify_select_all` / `replace_selection`), or
//! window messages posted to the bound target only (the window under the point,
//! or the target's focused window), checked against the target's pid and start
//! time; the pointer never moves.
//! Drive mode: refused-chord guard (`hooks::refused_chord` /
//! `modified_type_refused`), front-to-back z-order `click_stack` / `off_target`
//! (respecting `OwnWindows::shared()` and never leaking third-party app names
//! on the wire), modifier guard, and `SendInput` records tagged with
//! `EVENT_TAG` in `dwExtraInfo`; what the agent holds is tracked and released
//! (`keys::drive`, `Input::release_all`).
//! `open` and `copy` route through `open_target::plan_open` / `win::open`.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::time::{Duration, Instant};

use freefall_client_core::backend::Input;
use freefall_client_core::plan::{Held, PlannedEvent};
use freefall_client_core::privacy::TargetBinding;
use freefall_client_core::protocol::{CommandImage, Mode, Point};
use freefall_client_core::serde_json::Value;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationInvokePattern, IUIAutomationTextPattern,
    IUIAutomationValuePattern, TextPatternRangeEndpoint_End, TextPatternRangeEndpoint_Start, UIA_ButtonControlTypeId,
    UIA_ComboBoxControlTypeId, UIA_DocumentControlTypeId, UIA_EditControlTypeId, UIA_InvokePatternId,
    UIA_TextPatternId, UIA_ValuePatternId,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyboardLayout, HKL, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, IsWindowEnabled,
    KEYBD_EVENT_FLAGS, KEYBDINPUT, MAPVK_VK_TO_VSC, MOUSE_EVENT_FLAGS, MOUSEINPUT, MapVirtualKeyW, SendInput,
    VIRTUAL_KEY, VkKeyScanExW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CWP_SKIPINVISIBLE, CWP_SKIPTRANSPARENT, ChildWindowFromPointEx, GUITHREADINFO, GWL_STYLE, GetCursorPos,
    GetForegroundWindow, GetGUIThreadInfo, GetSystemMetrics, GetWindowLongW, GetWindowThreadProcessId, IsWindow,
    PostMessageW, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SMTO_ABORTIFHUNG,
    SendMessageTimeoutW, WM_GETTEXT, WM_GETTEXTLENGTH, WindowFromPoint,
};
use windows::core::BSTR;

use super::{monitor, open, probe};
use crate::background::{self, Msg, TextFieldOps, TextRange};
use crate::exec::{self, BackgroundRoute, SelectAllFlow};
use crate::keys::{self, EXTRA_INFO, Record};
use crate::open_target;
use crate::winlist;

/// Win32 Edit/RichEdit & Button message/style constants for Background ops.
const EM_REPLACESEL: u32 = 0x00C2;
const EM_GETPASSWORDCHAR: u32 = 0x00D2;
const BM_CLICK: u32 = 0x00F5;
const ES_PASSWORD: u32 = 0x0020;
const ES_READONLY: u32 = 0x0800;
const FIELD_MSG_TIMEOUT_MS: u32 = 200;
/// Cap on `WM_GETTEXTLENGTH` reads so a pathological control cannot OOM.
const MAX_FIELD_UTF16: usize = 1 << 20;
/// How long Private Drive waits for the target app to finish coming forward
/// before keyboard input (spec §8.4, matching macOS `frontmostWait = 0.5s`).
const FRONTMOST_WAIT: Duration = Duration::from_millis(500);
const FRONTMOST_POLL: Duration = Duration::from_millis(20);

/// Holds what the agent holds down in drive mode (so the modifier guard skips
/// it and `release_all` lets go of it), plus one-shot Background select-all
/// state and the Private target binding for `open`.
#[derive(Default)]
pub struct WinInput {
    held: Held,
    /// The layout the keys in `held` went down with (public #1561).
    held_layout: keys::HeldLayout<HKL>,
    /// Bound app instance in Private mode (`None` in full-screen sessions).
    bound: Option<TargetBinding>,
    /// Last resolved target app in full-screen Background mode (1:1 with macOS `lastPID`).
    last_bg_target: Option<TargetBinding>,
    /// Last child control HWND clicked in Background mode so follow-up typing
    /// reaches it even while the target window stays unfocused in the background.
    last_bg_hwnd: Option<isize>,
    /// One-shot `SelectedAll` tracker across sequential commands (spec §8.3).
    select_all: SelectAllFlow,
    /// Lazily created UIA client for Background `TextFieldOps`.
    uia: Option<IUIAutomation>,
    /// Local-only diagnostic note from the last Private Drive off-target block
    /// (never sent to the brain).
    last_local_note: Option<String>,
}

impl WinInput {
    pub fn new(bound: Option<TargetBinding>) -> Self {
        Self {
            bound,
            ..Self::default()
        }
    }

    /// Local-only note from the most recent `off_target_window` refusal (e.g.
    /// `"Blocked by Freefall"`), for local UI/diagnostics only.
    pub fn last_local_note(&self) -> Option<&str> {
        self.last_local_note.as_deref()
    }

    fn uia_client(&mut self) -> Option<&IUIAutomation> {
        if self.uia.is_none() {
            // SAFETY: COM is initialized (MTA) by `win::init` on this thread.
            self.uia = unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }.ok();
        }
        self.uia.as_ref()
    }
}

fn err(what: &'static str) -> impl Fn(windows::core::Error) -> String {
    move |e| format!("input: {what}: {e}")
}

/// Hit-test `screen`, looking past Freefall's own click-through overlay
/// windows (`WS_EX_TRANSPARENT` is only skipped by `WindowFromPoint` on the
/// overlay's own thread) while still honoring interactive pill hit rects.
fn window_at_point(screen: POINT) -> HWND {
    // SAFETY: read-only Win32 point hit-test.
    let h = unsafe { WindowFromPoint(screen) };
    let snap = background::own_window_snapshot();
    if !h.0.is_null() && !snap.click_through.contains(&(h.0 as isize)) {
        return h;
    }
    let px = screen.x as f64;
    let py = screen.y as f64;
    if snap
        .taking_clicks
        .iter()
        .any(|r| px >= r[0] && px <= r[0] + r[2] && py >= r[1] && py <= r[1] + r[3])
    {
        return h;
    }
    for w in probe::raw_windows() {
        if !w.visible || w.cloaked || w.iconic || snap.click_through.contains(&w.hwnd) {
            continue;
        }
        if screen.x >= w.bounds[0] && screen.x < w.bounds[2] && screen.y >= w.bounds[1] && screen.y < w.bounds[3] {
            let mut cur = probe::hwnd(w.hwnd);
            for _ in 0..32 {
                let mut client = screen;
                // SAFETY: valid live HWND from EnumWindows and stack POINT.
                let next = unsafe {
                    let _ = ScreenToClient(cur, &mut client);
                    ChildWindowFromPointEx(cur, client, CWP_SKIPINVISIBLE | CWP_SKIPTRANSPARENT)
                };
                if next.0.is_null() || next == cur {
                    break;
                }
                cur = next;
            }
            return cur;
        }
    }
    h
}

/// The window is the bound instance's (same pid, same start time). Handles both
/// classic Win32 windows/child controls and Store app `ApplicationFrameWindow`s.
fn owned_by(h: HWND, target: TargetBinding) -> bool {
    if h.0.is_null() {
        return false;
    }
    let pid_ok = probe::pid_of(h) == target.pid || probe::owner_of(h).0 == target.pid;
    pid_ok && probe::start_time(target.pid) == Some(target.start_time)
}

/// The target's control that takes keys: the thread's focus or caret window;
/// when both are null (the app is in the background, so Windows reports no
/// focus), the last clicked child control of `target` if still live, then the
/// thread's active window, then the topmost window. Each candidate must belong
/// to the target.
fn focus_window_with_fallback(target: TargetBinding, last_hwnd: Option<isize>) -> Result<HWND, String> {
    let windows = probe::windows();
    let top = winlist::paint_order(&windows, target)
        .last()
        .map(|(h, _)| probe::hwnd(*h))
        .ok_or("off_target_window")?;
    // A Store app's input thread is its CoreWindow's, not the frame host's.
    let top = probe::hwnd(probe::owner_of(top).1);
    // SAFETY: plain queries on a window of the target.
    unsafe {
        let thread = GetWindowThreadProcessId(top, None);
        let mut gui = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        let (focus_caret, active) = if GetGUIThreadInfo(thread, &mut gui).is_ok() {
            (
                [gui.hwndFocus.0 as isize, gui.hwndCaret.0 as isize],
                gui.hwndActive.0 as isize,
            )
        } else {
            ([0; 2], 0)
        };
        let chosen = if focus_caret[0] != 0 || focus_caret[1] != 0 {
            winlist::first_window(&focus_caret, top.0 as isize)
        } else if let Some(raw) = last_hwnd
            && raw != 0
            && IsWindow(Some(probe::hwnd(raw))).as_bool()
            && owned_by(probe::hwnd(raw), target)
        {
            raw
        } else {
            winlist::first_window(&[active], top.0 as isize)
        };
        let h = probe::hwnd(chosen);
        if !owned_by(h, target) {
            return Err("off_target_window".into());
        }
        Ok(h)
    }
}

fn post(h: HWND, msg: u32, wparam: usize, lparam: isize) -> Result<(), String> {
    // SAFETY: PostMessageW copies the values; the window was checked to be the target's.
    unsafe { PostMessageW(Some(h), msg, WPARAM(wparam), LPARAM(lparam)) }.map_err(err("post"))
}

// ---------------------------------------------------------------------------
// Background `TextFieldOps` (spec §8.3: verified Ctrl+A + in-place replace)
// ---------------------------------------------------------------------------

fn send_timeout(h: HWND, msg: u32, wparam: usize, lparam: isize) -> Option<usize> {
    let mut out = 0usize;
    // SAFETY: callers supply valid message parameters for `h`; `SMTO_ABORTIFHUNG`
    // guarantees a hung target window cannot stall the session loop.
    let ok = unsafe {
        SendMessageTimeoutW(
            h,
            msg,
            WPARAM(wparam),
            LPARAM(lparam),
            SMTO_ABORTIFHUNG,
            FIELD_MSG_TIMEOUT_MS,
            Some(&mut out),
        )
    };
    (ok.0 != 0).then_some(out)
}

/// Live Windows text control behind [`TextFieldOps`]: uses UIA `ValuePattern` /
/// `TextPattern` with `EM_GETSEL` / `EM_SETSEL` / `EM_REPLACESEL` support for
/// classic Win32 Edit and RichEdit controls.
struct WinTextField {
    target: TargetBinding,
    hwnd: HWND,
    last_hwnd: Option<isize>,
    is_edit: bool,
    uia_el: Option<IUIAutomationElement>,
}

impl WinTextField {
    fn open(uia: Option<&IUIAutomation>, target: TargetBinding, hwnd: HWND, last_hwnd: Option<isize>) -> Self {
        let is_edit = background::is_edit_class(&probe::class_name(hwnd));
        // SAFETY: UIA lookup on a live window handle owned by `target`.
        let uia_el = uia.and_then(|u| unsafe { u.ElementFromHandle(hwnd) }.ok());
        Self {
            target,
            hwnd,
            last_hwnd,
            is_edit,
            uia_el,
        }
    }

    fn insert_text_edit(&mut self, text: &str) -> bool {
        if self.is_secure() || !self.is_edit {
            return false;
        }
        let wide: Vec<u16> = OsStr::new(text).encode_wide().chain(std::iter::once(0)).collect();
        send_timeout(self.hwnd, EM_REPLACESEL, 1, wide.as_ptr() as isize).is_some()
    }

    fn value_pattern(&self) -> Option<IUIAutomationValuePattern> {
        let el = self.uia_el.as_ref()?;
        // SAFETY: pattern query on a live UIA element.
        unsafe { el.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) }.ok()
    }

    fn text_pattern(&self) -> Option<IUIAutomationTextPattern> {
        let el = self.uia_el.as_ref()?;
        // SAFETY: pattern query on a live UIA element.
        unsafe { el.GetCurrentPatternAs::<IUIAutomationTextPattern>(UIA_TextPatternId) }.ok()
    }

    fn has_writable_value_pattern(&self) -> bool {
        let Some(vp) = self.value_pattern() else {
            return false;
        };
        // SAFETY: read-only property query on a live ValuePattern.
        !unsafe { vp.CurrentIsReadOnly() }.map(|b| b.as_bool()).unwrap_or(true)
    }
}

impl TextFieldOps for WinTextField {
    fn is_secure(&self) -> bool {
        // SAFETY: read-only style read on `self.hwnd`.
        let style = unsafe { GetWindowLongW(self.hwnd, GWL_STYLE) } as u32;
        if (style & ES_PASSWORD) != 0 {
            return true;
        }
        if self.is_edit && send_timeout(self.hwnd, EM_GETPASSWORDCHAR, 0, 0).is_some_and(|ch| ch != 0) {
            return true;
        }
        match &self.uia_el {
            // Fail closed if UIA reports password OR cannot answer `IsPassword`.
            Some(el) => unsafe { el.CurrentIsPassword() }.map(|b| b.as_bool()).unwrap_or(true),
            // No UIA element: only trust classic Edit controls checked above.
            None => !self.is_edit,
        }
    }

    fn is_editable(&self) -> bool {
        // SAFETY: read-only enabled/style queries on `self.hwnd`.
        if !unsafe { IsWindowEnabled(self.hwnd) }.as_bool() {
            return false;
        }
        if self.is_edit {
            let style = unsafe { GetWindowLongW(self.hwnd, GWL_STYLE) } as u32;
            if (style & ES_READONLY) != 0 {
                return false;
            }
        }
        if let Some(el) = &self.uia_el {
            // SAFETY: read-only UIA queries on a live element.
            if unsafe { el.CurrentIsEnabled() }.map(|b| b.as_bool()) == Ok(false) {
                return false;
            }
            if let Some(vp) = self.value_pattern() {
                return !unsafe { vp.CurrentIsReadOnly() }.map(|b| b.as_bool()).unwrap_or(true);
            }
            if self.text_pattern().is_some() {
                return unsafe { el.CurrentControlType() }.is_ok_and(|ct| {
                    ct == UIA_EditControlTypeId || ct == UIA_DocumentControlTypeId || ct == UIA_ComboBoxControlTypeId
                });
            }
        }
        self.is_edit
    }

    fn matches_focus(&self, pid: u32, start_time: u64, hwnd: isize) -> bool {
        pid == self.target.pid
            && start_time == self.target.start_time
            && hwnd == self.hwnd.0 as isize
            && owned_by(self.hwnd, self.target)
            && focus_window_with_fallback(self.target, self.last_hwnd).is_ok_and(|h| h.0 as isize == hwnd)
    }

    fn read_value(&self) -> Option<String> {
        if self.is_secure() {
            return None;
        }
        if let Some(vp) = self.value_pattern() {
            // SAFETY: live ValuePattern read on a confirmed non-password control.
            if let Ok(v) = unsafe { vp.CurrentValue() } {
                return Some(v.to_string());
            }
        }
        if let Some(tp) = self.text_pattern() {
            // SAFETY: live TextPattern read on a confirmed non-password control.
            if let Ok(doc) = unsafe { tp.DocumentRange() }
                && let Ok(v) = unsafe { doc.GetText(-1) }
            {
                return Some(v.to_string());
            }
        }
        if !self.is_edit {
            return None;
        }
        let len = send_timeout(self.hwnd, WM_GETTEXTLENGTH, 0, 0)?;
        if len > MAX_FIELD_UTF16 {
            return None;
        }
        let mut buf = vec![0u16; len + 1];
        let got = send_timeout(self.hwnd, WM_GETTEXT, buf.len(), buf.as_mut_ptr() as isize)?;
        let n = got.min(len);
        Some(String::from_utf16_lossy(&buf[..n]))
    }

    fn read_selection(&self) -> Option<TextRange> {
        if self.is_secure() {
            return None;
        }
        if self.is_edit {
            let mut start = u32::MAX;
            let mut end = u32::MAX;
            if send_timeout(
                self.hwnd,
                background::EM_GETSEL,
                &mut start as *mut u32 as usize,
                &mut end as *mut u32 as isize,
            )
            .is_some()
                && start != u32::MAX
                && end != u32::MAX
                && end >= start
            {
                return Some(TextRange {
                    start: start as usize,
                    len: (end - start) as usize,
                });
            }
        }
        let tp = self.text_pattern()?;
        // SAFETY: live TextPattern selection read on a confirmed non-password control.
        unsafe {
            let doc = tp.DocumentRange().ok()?;
            let sel = tp.GetSelection().ok()?;
            if sel.Length().ok()? < 1 {
                return None;
            }
            let r = sel.GetElement(0).ok()?;
            let at_start = r
                .CompareEndpoints(TextPatternRangeEndpoint_Start, &doc, TextPatternRangeEndpoint_Start)
                .ok()?
                == 0;
            let at_end = r
                .CompareEndpoints(TextPatternRangeEndpoint_End, &doc, TextPatternRangeEndpoint_End)
                .ok()?
                == 0;
            let doc_len = self.read_value()?.encode_utf16().count();
            if at_start && at_end {
                return Some(TextRange { start: 0, len: doc_len });
            }
            let sel_len = r.GetText(-1).ok()?.to_string().encode_utf16().count();
            Some(TextRange {
                start: if at_start { 0 } else { 1 },
                len: if at_start {
                    sel_len.min(doc_len.saturating_sub(1))
                } else {
                    sel_len
                },
            })
        }
    }

    fn select_all(&mut self, _len_utf16: usize) -> bool {
        if self.is_secure() {
            return false;
        }
        if self.is_edit && send_timeout(self.hwnd, background::EM_SETSEL, 0, -1).is_some() {
            return true;
        }
        if let Some(tp) = self.text_pattern() {
            // SAFETY: selects full range on a live non-password TextPattern control.
            if let Ok(doc) = unsafe { tp.DocumentRange() }
                && unsafe { doc.Select() }.is_ok()
            {
                return true;
            }
        }
        false
    }

    fn set_selected_text(&mut self, text: &str) -> bool {
        if self.is_secure() || self.has_writable_value_pattern() {
            // Prefer UIA `ValuePattern.SetValue` (`via: ax-value`) when available (spec §8.3).
            return false;
        }
        if !self.is_edit {
            return false;
        }
        let wide: Vec<u16> = OsStr::new(text).encode_wide().chain(std::iter::once(0)).collect();
        send_timeout(self.hwnd, EM_REPLACESEL, 1, wide.as_ptr() as isize).is_some()
    }

    fn set_value(&mut self, text: &str) -> bool {
        if self.is_secure() {
            return false;
        }
        let Some(vp) = self.value_pattern() else {
            return false;
        };
        // SAFETY: live writable ValuePattern on a confirmed non-password control.
        if unsafe { vp.CurrentIsReadOnly() }.map(|b| b.as_bool()).unwrap_or(true) {
            return false;
        }
        unsafe { vp.SetValue(&BSTR::from(text)) }.is_ok()
    }
}

impl WinInput {
    /// Resolve the target process for Background mode: strictly `bound` in
    /// Private mode, or (in FullScreen mode, 1:1 with macOS `Executor.targetPID`)
    /// the non-Freefall window under the pointer, falling back to `last_bg_target`
    /// or the foreground non-Freefall window.
    fn resolve_background_target(
        &mut self,
        events: &[PlannedEvent],
        bound: Option<TargetBinding>,
    ) -> Result<TargetBinding, String> {
        if let Some(target) = bound {
            return Ok(target);
        }
        let own = std::process::id();
        if let Some((x, y)) = background::first_pointer_point(events) {
            let screen = POINT {
                x: x.floor() as i32,
                y: y.floor() as i32,
            };
            let h = window_at_point(screen);
            if h.0.is_null() {
                return Err("no_target_app".into());
            }
            let raw_pid = probe::pid_of(h);
            let owner_pid = {
                let o = probe::owner_of(h).0;
                if o != 0 { o } else { raw_pid }
            };
            if owner_pid == 0 || raw_pid == own || owner_pid == own {
                return Err("no_target_app".into());
            }
            let start_time = probe::start_time(owner_pid).ok_or("no_target_app")?;
            let resolved = TargetBinding {
                pid: owner_pid,
                start_time,
            };
            if self.last_bg_target != Some(resolved) {
                self.last_bg_hwnd = None;
            }
            self.last_bg_target = Some(resolved);
            return Ok(resolved);
        }
        if let Some(last) = self.last_bg_target
            && probe::start_time(last.pid) == Some(last.start_time)
        {
            return Ok(last);
        }
        // SAFETY: plain read of the foreground window handle.
        let fg = unsafe { GetForegroundWindow() };
        if !fg.0.is_null() {
            let raw_pid = probe::pid_of(fg);
            let owner_pid = {
                let o = probe::owner_of(fg).0;
                if o != 0 { o } else { raw_pid }
            };
            if owner_pid != 0
                && raw_pid != own
                && owner_pid != own
                && let Some(start_time) = probe::start_time(owner_pid)
            {
                let resolved = TargetBinding {
                    pid: owner_pid,
                    start_time,
                };
                self.last_bg_target = Some(resolved);
                return Ok(resolved);
            }
        }
        Err("no_target_app".into())
    }

    fn background(&mut self, events: &[PlannedEvent], target: TargetBinding) -> Result<&'static str, String> {
        let last_hwnd = self.last_bg_hwnd;
        match self.select_all.route(events, self.held.is_empty()) {
            BackgroundRoute::SelectAll => {
                let h = focus_window_with_fallback(target, last_hwnd)?;
                let uia = self.uia_client().cloned();
                let mut field = WinTextField::open(uia.as_ref(), target, h, last_hwnd);
                let token = background::verify_select_all(target, h.0 as isize, &mut field)?;
                self.select_all.arm(token);
                return Ok("ax-select-all");
            }
            BackgroundRoute::Replace { token, text } => {
                let h = probe::hwnd(token.hwnd);
                let uia = self.uia_client().cloned();
                let mut field = WinTextField::open(uia.as_ref(), target, h, last_hwnd);
                return background::replace_selection(
                    &token,
                    &text,
                    target,
                    self.held.is_empty(),
                    &mut field,
                    background::AX_TYPE_SETTLE_TIMEOUT_MS,
                    &mut |ms| std::thread::sleep(Duration::from_millis(ms)),
                );
            }
            BackgroundRoute::Messages => {}
        }
        exec::refused_input(events, &self.held.names(), true)?;

        // AX-first single left-click on enabled buttons (1:1 with macOS `Executor.axClick`):
        // fires `InvokePattern.Invoke()` / `BM_CLICK` without foreground mouse capture or cursor motion.
        if self.held.is_empty()
            && let Some((x, y)) = background::single_left_click_point(events)
        {
            let screen = POINT {
                x: x.floor() as i32,
                y: y.floor() as i32,
            };
            let h = window_at_point(screen);
            if !owned_by(h, target) {
                return Err("off_target_window".into());
            }
            self.last_bg_hwnd = Some(h.0 as isize);
            let uia = self.uia_client().cloned();
            if let Some(u) = uia.as_ref()
                && let Ok(el) = unsafe { u.ElementFromHandle(h) }
                && unsafe { el.CurrentProcessId() }.ok() == Some(target.pid as i32)
                && unsafe { el.CurrentControlType() }.ok() == Some(UIA_ButtonControlTypeId)
                && unsafe { el.CurrentIsEnabled() }.map(|b| b.as_bool()) == Ok(true)
                && let Ok(invoke) = unsafe { el.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId) }
                && unsafe { invoke.Invoke() }.is_ok()
            {
                return Ok("ax-press");
            }
            if background::is_button_class(&probe::class_name(h))
                && unsafe { IsWindowEnabled(h).as_bool() }
                && send_timeout(h, BM_CLICK, 0, 0).is_some()
            {
                return Ok("ax-press");
            }
        }

        // AX-first Unicode typing on editable non-password controls (1:1 with macOS `Executor.axType`):
        // uses `EM_REPLACESEL` / UIA `ValuePattern.SetValue` so inactive background controls accept text reliably.
        if self.held.is_empty()
            && let Some(text) = background::single_unicode_type(events)
            && !text.chars().any(|c| matches!(c, '\n' | '\r' | '\t'))
            && let Ok(h) = focus_window_with_fallback(target, self.last_bg_hwnd)
        {
            let uia = self.uia_client().cloned();
            let mut field = WinTextField::open(uia.as_ref(), target, h, self.last_bg_hwnd);
            if !field.is_secure() && field.is_editable() {
                let before = field.read_value().unwrap_or_default();
                if field.is_edit && field.insert_text_edit(text) {
                    if field
                        .read_value()
                        .is_some_and(|after| background::did_ax_insert(text, &before, &after, false))
                    {
                        return Ok("ax-insert");
                    }
                } else if field.has_writable_value_pattern() {
                    let next = if (before == "\n" || before == "\r\n") && !text.starts_with('\n') {
                        text.to_string()
                    } else {
                        format!("{before}{text}")
                    };
                    if field.set_value(&next)
                        && field
                            .read_value()
                            .is_some_and(|after| background::did_ax_insert(text, &before, &after, true))
                    {
                        return Ok("ax-value");
                    }
                }
            }
        }

        let msgs = background::messages(events)?;
        let mut focus: Option<HWND> = None;
        for m in msgs {
            match m {
                Msg::Mouse { msg, x, y, wparam } => {
                    let screen = POINT {
                        x: x.floor() as i32,
                        y: y.floor() as i32,
                    };
                    let h = window_at_point(screen);
                    if !owned_by(h, target) {
                        return Err("off_target_window".into());
                    }
                    if matches!(
                        msg,
                        background::WM_LBUTTONDOWN | background::WM_RBUTTONDOWN | background::WM_MBUTTONDOWN
                    ) {
                        self.last_bg_hwnd = Some(h.0 as isize);
                    }
                    let mut client = screen;
                    // SAFETY: valid window and out pointer.
                    unsafe {
                        let _ = ScreenToClient(h, &mut client);
                    }
                    post(h, msg, wparam, background::point_lparam(client.x, client.y))?;
                }
                Msg::Wheel { msg, x, y, delta } => {
                    let screen = POINT {
                        x: x.floor() as i32,
                        y: y.floor() as i32,
                    };
                    let h = window_at_point(screen);
                    if !owned_by(h, target) {
                        return Err("off_target_window".into());
                    }
                    post(
                        h,
                        msg,
                        ((delta as u16) as usize) << 16,
                        background::point_lparam(screen.x, screen.y),
                    )?;
                }
                Msg::Key { msg, vk } => {
                    let h = match focus {
                        Some(h) => h,
                        None => *focus.insert(focus_window_with_fallback(target, self.last_bg_hwnd)?),
                    };
                    // SAFETY: a pure mapping call.
                    let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) };
                    let extended = keys::EXTENDED_VKS.contains(&vk);
                    post(h, msg, vk as usize, background::key_lparam(msg, scan, extended))?;
                }
                Msg::Char { unit } => {
                    let h = match focus {
                        Some(h) => h,
                        None => *focus.insert(focus_window_with_fallback(target, self.last_bg_hwnd)?),
                    };
                    post(h, background::WM_CHAR, unit as usize, 1)?;
                }
                Msg::Sleep { ms } => std::thread::sleep(Duration::from_millis(ms)),
            }
        }
        Ok("pid-events")
    }
}

fn input(r: &Record) -> Option<INPUT> {
    Some(match *r {
        Record::Mouse { dx, dy, data, flags } => INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx,
                    dy,
                    mouseData: data as u32,
                    dwFlags: MOUSE_EVENT_FLAGS(flags),
                    time: 0,
                    dwExtraInfo: EXTRA_INFO,
                },
            },
        },
        Record::Key { vk, scan, flags } => INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(vk),
                    wScan: scan,
                    dwFlags: KEYBD_EVENT_FLAGS(flags),
                    time: 0,
                    dwExtraInfo: EXTRA_INFO,
                },
            },
        },
        Record::Sleep { .. } => return None,
    })
}

/// One SendInput call; returns how many records Windows accepted.
fn send(records: &[Record]) -> usize {
    let inputs: Vec<INPUT> = records.iter().filter_map(input).collect();
    if inputs.is_empty() {
        return records.len();
    }
    // SAFETY: a slice of fully initialized INPUT records.
    unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) as usize }
}

/// The virtual screen and the foreground thread's keyboard layout.
fn screen_and_layout() -> (keys::VirtualScreen, HKL) {
    // SAFETY: system metrics and the foreground thread's layout are plain reads.
    unsafe {
        let screen = [
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        ];
        let thread = GetWindowThreadProcessId(GetForegroundWindow(), None);
        (screen, GetKeyboardLayout(thread))
    }
}

fn layout_fn(layout: HKL) -> impl Fn(char) -> Option<i16> {
    move |c| {
        let mut units = [0u16; 2];
        // SAFETY: VkKeyScanExW is a pure lookup in the layout.
        (c.encode_utf16(&mut units).len() == 1).then(|| unsafe { VkKeyScanExW(units[0], layout) })
    }
}

/// Wait briefly (`FRONTMOST_WAIT`) for `target` to own the foreground window
/// before sending Private Drive keyboard events (spec §8.4).
fn wait_target_front(target: TargetBinding) -> bool {
    let deadline = Instant::now() + FRONTMOST_WAIT;
    loop {
        // SAFETY: plain read of the foreground window handle.
        let front = unsafe { GetForegroundWindow() };
        if owned_by(front, target) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(FRONTMOST_POLL);
    }
}

fn target_display_name(target: TargetBinding) -> String {
    probe::image_path(target.pid)
        .map(|p| {
            let base = p.rsplit(['\\', '/']).next().unwrap_or(&p);
            if base.len() > 4 && base[base.len() - 4..].eq_ignore_ascii_case(".exe") {
                base[..base.len() - 4].to_string()
            } else {
                base.to_string()
            }
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "the target app".into())
}

impl WinInput {
    fn drive(&mut self, events: &[PlannedEvent], target: Option<TargetBinding>) -> Result<&'static str, String> {
        self.select_all.clear();
        // Check refused session / app-only chords and modified-type BEFORE any OS call.
        exec::refused_input(events, &self.held.names(), target.is_some())?;
        // SAFETY: GetAsyncKeyState only reads key state.
        keys::modifier_guard(
            &|vk| unsafe { GetAsyncKeyState(vk as i32) } < 0,
            &keys::held_vks(&self.held),
        )?;
        if let Some(target) = target {
            self.last_local_note = None;
            // Private mode: front-to-back z-order `click_stack` (including
            // `OwnWindows::shared()` interactive rects on top and skipping
            // click-through overlays), plus foreground check for keys.
            let mut cursor = POINT::default();
            // SAFETY: plain read of the cursor position.
            unsafe {
                let _ = GetCursorPos(&mut cursor);
            }
            let keys_on_target = if exec::has_key_input(events) {
                wait_target_front(target)
            } else {
                // SAFETY: plain read of the foreground window handle.
                owned_by(unsafe { GetForegroundWindow() }, target)
            };
            let windows = probe::click_windows();
            let own = background::own_window_snapshot();
            let target_name = target_display_name(target);
            if let Err(report) = exec::check_drive_private(
                events,
                &windows,
                target,
                &target_name,
                std::process::id(),
                &own,
                (cursor.x as f64, cursor.y as f64),
                keys_on_target,
            ) {
                self.last_local_note = report.local_note;
                return Err(report.wire_error);
            }
        }
        let (screen, front_layout) = screen_and_layout();
        let layout = self.held_layout.for_batch(front_layout);
        // Checked again before each typed character after the first (#939
        // review): Esc, a takeover, a held modifier or another window in
        // front stops the line within one pause.
        let user_input = monitor::user_input_count;
        // SAFETY: GetAsyncKeyState only reads key state.
        let modifiers =
            |held: &Held| keys::modifier_guard(&|vk| unsafe { GetAsyncKeyState(vk as i32) } < 0, &keys::held_vks(held));
        // SAFETY: a plain read.
        let front = || unsafe { GetForegroundWindow() }.0 as isize;
        let on_target = |w: isize| target.is_none_or(|t| owned_by(HWND(w as *mut _), t));
        let mut watch = keys::TypingWatch::new(&user_input, &modifiers, &front, &on_target);
        let driven = keys::drive(
            events,
            screen,
            &layout_fn(layout),
            &mut self.held,
            &mut send,
            &mut |ms| std::thread::sleep(Duration::from_millis(ms)),
            &mut |ms, held| {
                std::thread::sleep(Duration::from_millis(ms));
                watch.check(held)
            },
        );
        self.held_layout.after_batch(&self.held, layout);
        driven?;
        Ok("hid-events")
    }
}

impl Input for WinInput {
    fn name(&self) -> &'static str {
        "win32"
    }

    fn supports_unbound_background(&self) -> bool {
        true
    }

    fn post(
        &mut self,
        events: &[PlannedEvent],
        mode: Mode,
        target: Option<TargetBinding>,
    ) -> Result<&'static str, String> {
        match mode {
            Mode::Background => {
                let resolved = self.resolve_background_target(events, target)?;
                self.background(events, resolved)
            }
            Mode::Drive => self.drive(events, target),
            Mode::DryRun | Mode::Guide => Err("bad_command: nothing is posted in this mode".into()),
        }
    }

    fn held(&self) -> Vec<String> {
        self.held.names()
    }

    fn release_all(&mut self) -> Result<Vec<String>, String> {
        self.select_all.clear();
        self.last_bg_hwnd = None;
        self.release_with(keys::release_records)
    }

    fn let_go(&mut self) -> Result<Vec<String>, String> {
        self.select_all.clear();
        self.last_bg_hwnd = None;
        self.release_with(keys::let_go_records)
    }

    fn begin_command(&mut self) {
        self.select_all.begin_command();
    }

    fn open(&mut self, target: &str, mode: Mode, private: Option<&str>) -> Result<Value, String> {
        let known = open::known_folders();
        let catalog = open::discover_apps();
        let bound = private.map(|name| {
            let exe = self.bound.and_then(|b| probe::image_path(b.pid)).or_else(|| {
                match open_target::resolve_app(name, &catalog) {
                    Ok(open_target::OpenTarget::App { path, .. }) => Some(path),
                    _ => None,
                }
            });
            exec::bound_target(name, exe, &open::is_registered_browser)
        });
        exec::run_open(
            target,
            mode,
            bound.as_ref(),
            &known,
            &open::is_plain_folder,
            &catalog,
            open::launch,
        )
    }

    fn copy(&mut self, image: &CommandImage, mode: Mode) -> Result<Value, String> {
        exec::run_copy(image, mode, open::write_clipboard_png)
    }

    fn pointer(&self) -> Option<Point> {
        let mut p = POINT::default();
        // SAFETY: plain read of the cursor position.
        unsafe { GetCursorPos(&mut p) }.ok().map(|()| Point {
            x: p.x as f64,
            y: p.y as f64,
        })
    }
}

type Records = fn(&Held, keys::VirtualScreen, &dyn Fn(char) -> Option<i16>) -> Vec<keys::Record>;

impl WinInput {
    fn release_with(&mut self, records_for: Records) -> Result<Vec<String>, String> {
        if self.held.is_empty() {
            return Ok(Vec::new());
        }
        let names = self.held.names();
        let (screen, front_layout) = screen_and_layout();
        let layout = self.held_layout.for_release(front_layout);
        let records = records_for(&self.held, screen, &layout_fn(layout));
        // Forget them either way: retrying a blocked release would only repeat.
        self.held.clear();
        if send(&records) < records.len() {
            return Err(format!("input: Windows blocked releasing {}", names.join(", ")));
        }
        Ok(names)
    }
}
