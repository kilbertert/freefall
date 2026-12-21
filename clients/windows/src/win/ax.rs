//! UI Automation on one resolved app at a time: ElementFromHandleBuildCache on each
//! of the target's top-level windows with one cache request (control view,
//! subtree), then `uia::to_ax`. Field values are read afterwards for plain
//! text fields only; a password field, and anything under one, is never read.
//!
//! A Store app is read from its CoreWindow (winlist::owner), never from the
//! frame host that draws every Store app.
//!
//! Acting never touches the pointer: InvokePattern, TogglePattern,
//! SelectionItemPattern, ExpandCollapsePattern, ValuePattern.SetValue and
//! SetFocus on the element the session picked from the table, and as the last
//! press choice LegacyIAccessible DoDefaultAction (classic Win32 controls with
//! none of those patterns). One action is chosen in `uia::plan_act`; never a
//! password field.

use freefall_client_core::backend::{Accessibility, AxAction};
use freefall_client_core::privacy::{AxNode, TargetBinding};
use freefall_client_core::protocol::AxElement;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    CUIAutomation, CUIAutomation8, IUIAutomation, IUIAutomation2, IUIAutomationCacheRequest, IUIAutomationCondition,
    IUIAutomationElement, IUIAutomationExpandCollapsePattern, IUIAutomationInvokePattern,
    IUIAutomationLegacyIAccessiblePattern, IUIAutomationSelectionItemPattern, IUIAutomationTogglePattern,
    IUIAutomationValuePattern, TreeScope_Descendants, TreeScope_Subtree, UIA_AutomationIdPropertyId,
    UIA_BoundingRectanglePropertyId, UIA_ClassNamePropertyId, UIA_ControlTypePropertyId, UIA_ExpandCollapsePatternId,
    UIA_HelpTextPropertyId, UIA_InvokePatternId, UIA_IsDialogPropertyId, UIA_IsEnabledPropertyId,
    UIA_IsPasswordPropertyId, UIA_LegacyIAccessiblePatternId, UIA_NamePropertyId, UIA_PROPERTY_ID,
    UIA_ProcessIdPropertyId, UIA_SelectionItemPatternId, UIA_TogglePatternId, UIA_ValuePatternId,
    UIA_WindowIsModalPropertyId,
};
use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;
use windows::core::{BSTR, Interface};

use super::probe;
use crate::exec::{self, FocusError, FocusedInfo};
use crate::secure_mask::{self, FocusProbe, PageCheck, VisibleScan};
use crate::uia::{self, Patterns, UiaAct, UiaElement, property};
use crate::winlist;

// The pure module's ids are the SDK's: checked when this compiles for Windows.
const _: () = {
    assert!(UIA_BoundingRectanglePropertyId.0 == property::BOUNDING_RECTANGLE);
    assert!(UIA_ProcessIdPropertyId.0 == property::PROCESS_ID);
    assert!(UIA_ControlTypePropertyId.0 == property::CONTROL_TYPE);
    assert!(UIA_NamePropertyId.0 == property::NAME);
    assert!(UIA_IsEnabledPropertyId.0 == property::IS_ENABLED);
    assert!(UIA_AutomationIdPropertyId.0 == property::AUTOMATION_ID);
    assert!(UIA_HelpTextPropertyId.0 == property::HELP_TEXT);
    assert!(UIA_IsPasswordPropertyId.0 == property::IS_PASSWORD);
    assert!(UIA_ClassNamePropertyId.0 == property::CLASS_NAME);
    assert!(UIA_WindowIsModalPropertyId.0 == property::WINDOW_IS_MODAL);
    assert!(UIA_IsDialogPropertyId.0 == property::IS_DIALOG);
};

/// Bounds of one read, so a huge app cannot stall the session.
const MAX_NODES: usize = 3000;
const MAX_DEPTH: usize = 40;

fn err(what: &'static str) -> impl Fn(windows::core::Error) -> String {
    move |e| format!("uia: {what}: {e}")
}

/// A cached boolean property; false when it is not cached, not supported or
/// not a boolean.
unsafe fn cached_bool(e: &IUIAutomationElement, id: i32) -> bool {
    // SAFETY: a cached read on an element from this thread's UIA client.
    unsafe { e.GetCachedPropertyValue(UIA_PROPERTY_ID(id)) }
        .ok()
        .and_then(|v| bool::try_from(&v).ok())
        .unwrap_or(false)
}

pub struct WinAx {
    /// Background mode (#747): focus-stealing UIA actions are refused.
    background: bool,
    uia: IUIAutomation,
    focus: Option<IUIAutomation2>,
    cache: IUIAutomationCacheRequest,
    /// Live elements of the last read, indexed by `UiaElement::handle`.
    store: Vec<IUIAutomationElement>,
    last: Vec<UiaElement>,
}

impl WinAx {
    pub fn new(background: bool) -> Result<WinAx, String> {
        // SAFETY: COM is initialized (MTA) by win::init.
        unsafe {
            let uia: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).map_err(err("CUIAutomation"))?;
            let cache = uia.CreateCacheRequest().map_err(err("cache request"))?;
            for id in property::CACHED {
                cache.AddProperty(UIA_PROPERTY_ID(id)).map_err(err("cache property"))?;
            }
            for id in property::DIALOG {
                // An older system refuses IsDialog: the others still tell a dialog.
                let _ = cache.AddProperty(UIA_PROPERTY_ID(id));
            }
            cache.SetTreeScope(TreeScope_Subtree).map_err(err("tree scope"))?;
            cache
                .SetTreeFilter(&uia.ControlViewCondition().map_err(err("control view"))?)
                .map_err(err("tree filter"))?;
            // Focus reporting is optional. Never fall back to an unbounded client.
            let focus = CoCreateInstance::<_, IUIAutomation2>(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)
                .and_then(|client| {
                    client.SetConnectionTimeout(150)?;
                    client.SetTransactionTimeout(150)?;
                    Ok(client)
                })
                .ok();
            Ok(WinAx {
                background,
                uia,
                focus,
                cache,
                store: Vec::new(),
                last: Vec::new(),
            })
        }
    }

    /// One cached element to the pure struct; its value read only when allowed.
    fn read(&mut self, e: &IUIAutomationElement, under_password: bool, depth: usize) -> Result<UiaElement, String> {
        // SAFETY: cached reads on an element from this thread's UIA client.
        unsafe {
            let control_type = e.CachedControlType().map(|c| c.0).unwrap_or(0); // unknown: "group", never listed as a control
            let is_password = e.CachedIsPassword().map(|b| b.as_bool()).unwrap_or(true); // unknown: treat as secret
            let r = e.CachedBoundingRectangle().unwrap_or_default();
            let mut out = UiaElement {
                handle: self.store.len(),
                control_type,
                name: e.CachedName().map(|s| s.to_string()).unwrap_or_default(),
                automation_id: e.CachedAutomationId().map(|s| s.to_string()).unwrap_or_default(),
                help_text: e.CachedHelpText().map(|s| s.to_string()).unwrap_or_default(),
                is_enabled: e.CachedIsEnabled().map(|b| b.as_bool()).unwrap_or(false),
                is_password,
                process_id: e.CachedProcessId().unwrap_or(0) as u32,
                class_name: e.CachedClassName().map(|s| s.to_string()).unwrap_or_default(),
                is_dialog: cached_bool(e, property::IS_DIALOG),
                is_modal: cached_bool(e, property::WINDOW_IS_MODAL),
                // Screen rect for now; mapped to frame pixels by `tree`.
                rect: [
                    r.left as i64,
                    r.top as i64,
                    (r.right - r.left) as i64,
                    (r.bottom - r.top) as i64,
                ],
                ..Default::default()
            };
            self.store.push(e.clone());
            if uia::reads_value(control_type, is_password, under_password)
                && let Ok(p) = e.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                && let Ok(v) = p.CurrentValue()
            {
                out.value = Some(uia::clip_value(&v.to_string()));
            }
            if depth < MAX_DEPTH
                && self.store.len() < MAX_NODES
                && let Ok(children) = e.GetCachedChildren()
            {
                let n = children.Length().unwrap_or(0);
                for i in 0..n {
                    if self.store.len() >= MAX_NODES {
                        break;
                    }
                    if let Ok(c) = children.GetElement(i) {
                        let child = self.read(&c, under_password || is_password, depth + 1)?;
                        out.children.push(child);
                    }
                }
            }
            Ok(out)
        }
    }

    fn patterns(e: &IUIAutomationElement) -> Patterns {
        // SAFETY: pattern queries on a live element; failures mean "not supported".
        unsafe {
            Patterns {
                invoke: e
                    .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                    .is_ok(),
                toggle: e
                    .GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                    .is_ok(),
                selection_item: e
                    .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
                    .is_ok(),
                expand_collapse: e
                    .GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
                    .is_ok(),
                value: e
                    .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    .is_ok(),
                default_action: e
                    .GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(UIA_LegacyIAccessiblePatternId)
                    .and_then(|p| p.CurrentDefaultAction())
                    .is_ok_and(|a| !a.is_empty()),
            }
        }
    }
}

fn map_rects(e: &mut UiaElement, region: [f64; 4], frame: [u32; 2]) {
    let r = e.rect;
    e.rect = uia::frame_rect([r[0] as f64, r[1] as f64, r[2] as f64, r[3] as f64], region, frame);
    for c in &mut e.children {
        map_rects(c, region, frame);
    }
}

/// The same executable stem as the app picker, never a full path or document title.
fn app_name(pid: u32) -> Option<String> {
    let image = probe::image_path(pid)?;
    Some(std::path::Path::new(&image).file_stem()?.to_string_lossy().into_owned())
}

impl Accessibility for WinAx {
    fn query_unbound(
        &mut self,
        app: Option<&str>,
        region: [f64; 4],
        frame: [u32; 2],
    ) -> Result<(Option<String>, Vec<AxElement>), String> {
        let target = match app.map(str::trim).filter(|name| !name.is_empty()) {
            Some(name) => super::find_target(name).ok(),
            None => foreground_pid().and_then(|pid| {
                Some(TargetBinding {
                    pid,
                    start_time: probe::start_time(pid)?,
                })
            }),
        };
        let Some(binding) = target.filter(|t| t.pid != std::process::id()) else {
            return Ok((None, Vec::new()));
        };
        let name = app_name(binding.pid);
        let tree = match self.tree(binding, region, frame) {
            // The app can close between resolution and the tree's identity check.
            Err(_) if probe::start_time(binding.pid) != Some(binding.start_time) => return Ok((None, Vec::new())),
            result => result?,
        };
        let (elements, _) = freefall_client_core::privacy::element_table(&tree, binding, frame);
        Ok((name, elements))
    }

    fn focused_summary(&self, target: Option<TargetBinding>) -> Option<([String; 2], Option<String>)> {
        let pid = foreground_pid()?;
        if pid == std::process::id()
            || target.is_some_and(|t| t.pid != pid || probe::start_time(pid) != Some(t.start_time))
        {
            return None;
        }
        // SAFETY: same-thread COM client. Fail closed before reading even the
        // control name if ownership or password status is unknown.
        unsafe {
            let el = self.focus.as_ref()?.GetFocusedElement().ok()?;
            if el.CurrentProcessId().ok()? as u32 != pid || el.CurrentIsPassword().ok()?.as_bool() {
                return None;
            }
            let role = uia::role(el.CurrentControlType().ok()?.0);
            let title = el.CurrentName().ok()?.to_string().chars().take(80).collect();
            let name = app_name(pid);
            if target.is_some_and(|t| probe::start_time(pid) != Some(t.start_time)) {
                return None;
            }
            Some(([role.into(), title], name))
        }
    }

    fn tree(&mut self, target: TargetBinding, region: [f64; 4], frame: [u32; 2]) -> Result<Vec<AxNode>, String> {
        self.store.clear();
        self.last.clear();
        if probe::start_time(target.pid) != Some(target.start_time) {
            return Err("uia: the target app exited".into());
        }
        // Only the target's own top-level windows: no other process is read.
        // File Explorer's desktop and taskbars are left out (winlist::ax_windows).
        let windows = probe::windows();
        let classes: Vec<(isize, String)> = winlist::paint_order(&windows, target)
            .into_iter()
            .rev()
            .map(|(hwnd, _)| (hwnd, probe::class_name(probe::hwnd(hwnd))))
            .collect();
        let classes: Vec<(isize, &str)> = classes.iter().map(|(h, c)| (*h, c.as_str())).collect();
        for hwnd in winlist::ax_windows(&classes) {
            // A Store app is read from its CoreWindow: the frame around it
            // belongs to the frame host, and to_ax drops other processes' nodes.
            let (pid, root) = probe::owner_of(probe::hwnd(hwnd));
            if pid != target.pid {
                continue; // changed owner between the list and the read
            }
            // SAFETY: a window of the target, checked just above.
            let root = match unsafe { self.uia.ElementFromHandleBuildCache(probe::hwnd(root), &self.cache) } {
                Ok(r) => r,
                Err(_) => continue, // closed between the list and the read
            };
            let mut e = self.read(&root, false, 0)?;
            map_rects(&mut e, region, frame);
            self.last.push(e);
        }
        let start = probe::memo_start_time();
        Ok(self.last.iter().map(|e| uia::to_ax(e, &start)).collect())
    }

    fn act(&mut self, target: TargetBinding, element: &AxElement, action: &AxAction) -> Result<&'static str, String> {
        let start = probe::memo_start_time();
        let found = uia::locate(&self.last, element, &start, target)
            .ok_or("stale_target")?
            .clone();
        let live = self.store.get(found.handle).ok_or("stale_target")?.clone();
        let mut e = found;
        e.patterns = Self::patterns(&live);
        // The current text, to append to (never read for a password field:
        // plan_act refuses those before anything is read or written).
        let current = if matches!(action, AxAction::Insert(_)) && !e.is_password {
            // SAFETY: ValuePattern on a live, non-password element of the target.
            unsafe {
                let p = live
                    .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    .ok();
                if let Some(p) = &p
                    && p.CurrentIsReadOnly().map(|b| b.as_bool()).unwrap_or(true)
                {
                    return Err("bad_command: the field is read-only".into());
                }
                p.and_then(|p| p.CurrentValue().ok()).map(|v| v.to_string())
            }
        } else {
            None
        };
        let act = uia::plan_act(&e, action, current.as_deref(), self.background)?;
        // SAFETY: pattern calls on a live element of the bound target.
        unsafe {
            match &act {
                UiaAct::Invoke => live
                    .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                    .and_then(|p| p.Invoke()),
                UiaAct::Toggle => live
                    .GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                    .and_then(|p| p.Toggle()),
                UiaAct::Select => live
                    .GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
                    .and_then(|p| p.Select()),
                UiaAct::Expand => live
                    .GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(UIA_ExpandCollapsePatternId)
                    .and_then(|p| p.Expand()),
                UiaAct::DefaultAction => live
                    .GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(UIA_LegacyIAccessiblePatternId)
                    .and_then(|p| p.DoDefaultAction()),
                UiaAct::Focus => live.SetFocus(),
                UiaAct::SetValue(v) => live
                    .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                    .and_then(|p| p.SetValue(&BSTR::from(v.as_str()))),
            }
        }
        .map_err(err("act"))?;
        Ok(act.via())
    }
}

// ---------------------------------------------------------------------------
// SecureFieldMask scans (spec §8.2): the focused element (Layer 1) and the
// password fields on screen (Layer 2). Only `IsPassword`, the process id,
// control type, framework and bounding rectangle are read: never a value.
// ---------------------------------------------------------------------------

/// Layer-1 UIA timeouts: `MESSAGING_TIMEOUT_S` per call, `FOCUS_WAIT_S` overall.
const FOCUS_CONNECTION_MS: u32 = (secure_mask::FOCUS_WAIT_S * 1000.0) as u32;
const FOCUS_TRANSACTION_MS: u32 = (secure_mask::MESSAGING_TIMEOUT_S * 1000.0) as u32;
/// Layer-2 scans stop at `SCAN_DEADLINE_S`.
const SCAN_MS: u32 = (secure_mask::SCAN_DEADLINE_S * 1000.0) as u32;
/// Password rects kept per scan: more is a capped scan.
const MAX_PASSWORD_RECTS: usize = 64;

fn uia_client(connection_ms: u32, transaction_ms: u32) -> Result<(IUIAutomation, IUIAutomationCondition), String> {
    // SAFETY: COM is initialized (MTA) by win::init on this thread.
    unsafe {
        let uia: IUIAutomation =
            CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).map_err(err("CUIAutomation"))?;
        // Windows 8+: a hung app cannot stall the capture loop for long.
        if let Ok(two) = uia.cast::<IUIAutomation2>() {
            let _ = two.SetConnectionTimeout(connection_ms);
            let _ = two.SetTransactionTimeout(transaction_ms);
        }
        let password = uia
            .CreatePropertyCondition(UIA_IsPasswordPropertyId, &VARIANT::from(true))
            .map_err(err("password condition"))?;
        Ok((uia, password))
    }
}

/// The process that owns the foreground window (a Store app's, not the
/// frame host's), when Windows names one.
pub fn foreground_pid() -> Option<u32> {
    // SAFETY: a plain read.
    let h = unsafe { GetForegroundWindow() };
    if h.0.is_null() {
        return None;
    }
    Some(probe::owner_of(h).0).filter(|pid| *pid != 0)
}

fn rect_of(r: windows::Win32::Foundation::RECT) -> [f64; 4] {
    [
        r.left as f64,
        r.top as f64,
        (r.right - r.left) as f64,
        (r.bottom - r.top) as f64,
    ]
}

/// The two UIA clients `SecureFieldMask` reads with: short timeouts for the
/// focused element, the scan deadline for the password-field search.
pub struct SecureProbe {
    focus: IUIAutomation,
    focus_password: IUIAutomationCondition,
    scan: IUIAutomation,
    scan_password: IUIAutomationCondition,
}

impl SecureProbe {
    pub fn new() -> Result<SecureProbe, String> {
        let (focus, focus_password) = uia_client(FOCUS_CONNECTION_MS, FOCUS_TRANSACTION_MS)?;
        let (scan, scan_password) = uia_client(SCAN_MS, SCAN_MS)?;
        Ok(SecureProbe {
            focus,
            focus_password,
            scan,
            scan_password,
        })
    }

    /// Layer 1 for one frame: the verdict on the focused element, and that
    /// element (for the deep web-area check). `private_pid`: the bound app.
    pub fn focus(&self, private_pid: Option<u32>) -> (FocusProbe, Option<IUIAutomationElement>) {
        let fg = foreground_pid();
        if private_pid.is_some() && fg != private_pid {
            // Not in the Private frame: no UIA call at all.
            return (exec::classify_focus(Ok(None), private_pid, fg), None);
        }
        // SAFETY: UIA reads on this thread's client; failures are classified.
        let read = unsafe {
            match self.focus.GetFocusedElement() {
                Err(e) => Err(exec::focus_error(e.code().0)),
                Ok(el) => {
                    let pid = el.CurrentProcessId().map(|p| p as u32);
                    let is_password = el.CurrentIsPassword().map(|b| b.as_bool()).ok();
                    let control_type = el.CurrentControlType().map(|c| c.0).unwrap_or(0);
                    let framework = el.CurrentFrameworkId().map(|s| s.to_string()).unwrap_or_default();
                    let rect = el.CurrentBoundingRectangle().map(rect_of).unwrap_or_default();
                    let native = el.CurrentNativeWindowHandle().map(|h| h.0 as isize).unwrap_or(0);
                    match pid {
                        Err(e) => Err(exec::focus_error(e.code().0)),
                        Ok(pid) => Ok((
                            Some(FocusedInfo {
                                pid,
                                is_password,
                                control_type,
                                framework,
                                rect,
                                page_id: (u64::from(pid) << 32) ^ native as u64,
                            }),
                            el,
                        )),
                    }
                }
            }
        };
        match read {
            Err(e) => (exec::classify_focus(Err(e), private_pid, fg), None),
            Ok((info, el)) => (exec::classify_focus(Ok(info), private_pid, fg), Some(el)),
        }
    }

    /// Deep web-area check under the focused document: any password field
    /// is `FoundPassword`; a timeout or failure never counts as clean.
    pub fn page_check(&self, document: &IUIAutomationElement) -> PageCheck {
        // SAFETY: a FindAll on a live element of this thread's client.
        match unsafe { document.FindAll(TreeScope_Descendants, &self.focus_password) } {
            Ok(found) => match unsafe { found.Length() } {
                Ok(0) => PageCheck::Clean,
                Ok(_) => PageCheck::FoundPassword,
                Err(_) => PageCheck::Failed,
            },
            Err(e) if exec::focus_error(e.code().0) == FocusError::Timeout => PageCheck::Capped,
            Err(_) => PageCheck::Failed,
        }
    }

    /// Layer 2: every password field on `pid`'s visible windows, global
    /// physical pixels. A timeout, the deadline or too many fields mark the
    /// scan capped (the rects found so far are still blacked out).
    pub fn scan(&self, pid: u32) -> VisibleScan {
        let started = std::time::Instant::now();
        let deadline = std::time::Duration::from_millis(u64::from(SCAN_MS));
        let mut out = VisibleScan::default();
        for (hwnd, w) in probe::windows() {
            if w.owner.pid != pid || !w.on_screen {
                continue;
            }
            if started.elapsed() >= deadline || out.rects.len() >= MAX_PASSWORD_RECTS {
                out.capped = true;
                break;
            }
            // A Store app is read from its CoreWindow, never the frame host.
            let (_, root) = probe::owner_of(probe::hwnd(hwnd));
            // SAFETY: UIA reads on a window of `pid`; failures mark the scan capped.
            unsafe {
                let Ok(root) = self.scan.ElementFromHandle(probe::hwnd(root)) else {
                    continue; // closed between the list and the read
                };
                let found = match root.FindAll(TreeScope_Descendants, &self.scan_password) {
                    Ok(f) => f,
                    Err(_) => {
                        out.capped = true;
                        continue;
                    }
                };
                for i in 0..found.Length().unwrap_or(0) {
                    if out.rects.len() >= MAX_PASSWORD_RECTS {
                        out.capped = true;
                        break;
                    }
                    if let Ok(el) = found.GetElement(i)
                        && let Ok(r) = el.CurrentBoundingRectangle()
                    {
                        out.rects.push(rect_of(r));
                    }
                }
            }
        }
        out
    }
}
