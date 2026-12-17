//! Win32 60 Hz Per-Monitor-V2 layered overlay window host.
//!
//! Creates one top-most, borderless, non-activating layered window per display
//! (`WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`)
//! updated at 60 Hz via `UpdateLayeredWindow` with premultiplied BGRA pixels.
//!
//! Security, privacy & Win32 invariants:
//! - Click-through everywhere except over an active confirmation or label pill;
//!   `WS_EX_TRANSPARENT` and `WM_NCHITTEST` toggle dynamically and stay in sync
//!   with [`crate::overlay::OwnWindows`] (in physical virtual-screen pixels on
//!   mixed-DPI layouts via [`crate::overlay::DisplayLayout`]).
//! - Any keyboard or mouse message carrying [`crate::overlay::EVENT_TAG`]
//!   (`0x05C7_D1FE`) is dropped in `WndProc` and in the confirmation `Esc`
//!   low-level hook; approvals also enforce [`crate::overlay::InjectedInput`]
//!   (`posting + 0.3 s`) and [`crate::overlay::APPROVE_SETTLE_SECS`] (`0.5 s`),
//!   and `Return` never approves a confirmation pill.
//! - Companion overlay windows default to `WDA_EXCLUDEFROMCAPTURE`
//!   (`visible_to_capture = false`) even when drawings are visible in full-screen
//!   mode, switching to `WDA_NONE` only when `"Let the model see Freefall"` is
//!   enabled (`OverlayLayerKind::Companion`); drawing-layer windows follow
//!   `drawings_visible && !private_mode` (`OverlayLayerKind::Drawing`).
//! - No `RefCell` borrow is ever held across a Win32 call that may re-enter
//!   `overlay_wndproc` (`SetWindowPos`, `UpdateLayeredWindow`, `ShowWindow`,
//!   `DestroyWindow`, `CreateWindowExW`, `SetTimer`, `KillTimer`).

use std::cell::RefCell;
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};

use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, CreateCompatibleDC,
    CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, EnumDisplayMonitors, GetMonitorInfoW, HBITMAP, HDC,
    HGDIOBJ, HMONITOR, MONITORINFO, SelectObject,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWL_EXSTYLE, GWLP_USERDATA,
    GetCursorPos, GetMessageExtraInfo, GetMessageW, GetSystemMetrics, GetWindowLongPtrW, HC_ACTION, HHOOK, HTCLIENT,
    HTTRANSPARENT, HWND_TOPMOST, KBDLLHOOKSTRUCT, KillTimer, MA_NOACTIVATE, MSG, PostMessageW, PostQuitMessage,
    RegisterClassExW, SM_CXSCREEN, SM_CYSCREEN, SPI_GETCLIENTAREAANIMATION, SPI_GETHIGHCONTRAST, SW_HIDE,
    SW_SHOWNOACTIVATE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    SetTimer, SetWindowDisplayAffinity, SetWindowLongPtrW, SetWindowPos, SetWindowsHookExW, ShowWindow,
    SystemParametersInfoW, TranslateMessage, ULW_ALPHA, UnhookWindowsHookEx, UpdateLayeredWindow,
    WDA_EXCLUDEFROMCAPTURE, WDA_NONE, WH_KEYBOARD_LL, WINDOW_DISPLAY_AFFINITY, WINDOW_EX_STYLE, WM_APP, WM_CLOSE,
    WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_KEYDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE,
    WM_NCHITTEST, WM_SYSKEYDOWN, WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{BOOL, PCWSTR, w};

use crate::hooks::{self, Pumped};
use crate::overlay::flight::{DisplayLayout, DisplayMonitor, PhysicalMonitor};
use crate::overlay::model::{
    BuddyModel, ConfirmKeyOutcome, ConfirmSource, InjectedInput, OverlayInputKind, OverlayLayerKind, OwnWindows,
    PillHit, PillLayout, drops_injected, exclude_from_capture_for_layer, live_injected_reason, monotonic_now,
    should_exclude_from_capture,
};
use crate::overlay::render::{Canvas, measure_text, render_overlay_frame};
use crate::overlay::theme::{AccessibilitySettings, ColorScheme};
use crate::overlay::{Point, Rect};

const OVERLAY_CLASS: PCWSTR = w!("FreefallBuddyOverlayWindow");
const TIMER_ID: usize = 1;
const FRAME_INTERVAL_MS: u32 = 16; // ~60 Hz
const WM_MOUSELEAVE: u32 = 0x02A3;
const WM_APP_REFRESH_AFFINITY: u32 = WM_APP + 1;
const WM_APP_HIDE: u32 = WM_APP + 2;
const WM_APP_SHOW: u32 = WM_APP + 3;
const WM_APP_REBUILD: u32 = WM_APP + 4;
const WM_APP_SHUTDOWN: u32 = WM_APP + 5;

const BASE_EX_STYLE: WINDOW_EX_STYLE =
    WINDOW_EX_STYLE(WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0 | WS_EX_TOPMOST.0 | WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0);

/// Read a DWORD value from `HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize`.
fn read_personalize_dword(value_name: PCWSTR) -> Option<u32> {
    let mut data = 0u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: plain registry query into stack DWORD buffer.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            value_name,
            RRF_RT_REG_DWORD,
            None,
            Some(&mut data as *mut u32 as *mut c_void),
            Some(&mut size),
        )
    };
    status.is_ok().then_some(data)
}

/// Query Windows `SPI_GETCLIENTAREAANIMATION` (and `FREEFALL_REDUCE_MOTION=1` override).
pub fn read_reduce_motion() -> bool {
    if std::env::var("FREEFALL_REDUCE_MOTION").ok().as_deref() == Some("1") {
        return true;
    }
    let mut animations_enabled = BOOL(1);
    // SAFETY: valid out pointer to BOOL for SPI_GETCLIENTAREAANIMATION.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some(&mut animations_enabled as *mut BOOL as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    ok.is_ok() && !animations_enabled.as_bool()
}

/// Query Windows `SPI_GETHIGHCONTRAST` (`HCF_HIGHCONTRASTON`).
pub fn read_increase_contrast() -> bool {
    let mut hc = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    // SAFETY: properly sized HIGHCONTRASTW out struct.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            hc.cbSize,
            Some(&mut hc as *mut HIGHCONTRASTW as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    ok.is_ok() && (hc.dwFlags.0 & HCF_HIGHCONTRASTON.0) != 0
}

/// Query Windows transparency preference (`EnableTransparency == 0` or `FREEFALL_SOLID=1`).
pub fn read_reduce_transparency() -> bool {
    if std::env::var("FREEFALL_SOLID").ok().as_deref() == Some("1") {
        return true;
    }
    read_personalize_dword(w!("EnableTransparency")) == Some(0)
}

/// Query Windows Light/Dark app theme (`AppsUseLightTheme == 0` -> Dark).
pub fn read_color_scheme() -> ColorScheme {
    match read_personalize_dword(w!("AppsUseLightTheme")) {
        Some(0) => ColorScheme::Dark,
        _ => ColorScheme::Light,
    }
}

/// Combined Windows accessibility settings snapshot.
pub fn read_accessibility() -> AccessibilitySettings {
    let mut env = AccessibilitySettings::from_env();
    env.reduce_motion |= read_reduce_motion();
    env.reduce_transparency |= read_reduce_transparency();
    env.increase_contrast |= read_increase_contrast();
    env
}

/// Apply `SetWindowDisplayAffinity` to `hwnd` for the drawing layer: uses
/// `WDA_EXCLUDEFROMCAPTURE` unless `drawings_visible && !private_mode`.
pub fn apply_capture_affinity(hwnd: HWND, drawings_visible: bool, private_mode: bool) -> Result<(), String> {
    apply_capture_affinity_raw(hwnd, should_exclude_from_capture(drawings_visible, private_mode))
}

/// Apply `SetWindowDisplayAffinity` honoring [`OverlayConfig::layer`]:
/// - `Companion` (default): `WDA_EXCLUDEFROMCAPTURE` unless `visible_to_capture` is true.
/// - `Drawing`: `WDA_EXCLUDEFROMCAPTURE` unless `drawings_visible && !private_mode`.
pub fn apply_capture_affinity_for_config(hwnd: HWND, cfg: OverlayConfig) -> Result<(), String> {
    let exclude = exclude_from_capture_for_layer(
        cfg.layer,
        cfg.visible_to_capture,
        cfg.drawings_visible,
        cfg.private_mode,
    );
    apply_capture_affinity_raw(hwnd, exclude)
}

fn apply_capture_affinity_raw(hwnd: HWND, exclude: bool) -> Result<(), String> {
    let affinity: WINDOW_DISPLAY_AFFINITY = if exclude { WDA_EXCLUDEFROMCAPTURE } else { WDA_NONE };
    // SAFETY: `hwnd` is our own top-level layered overlay window.
    unsafe { SetWindowDisplayAffinity(hwnd, affinity) }.map_err(|e| format!("overlay: display affinity: {e}"))
}

unsafe extern "system" fn enum_monitor_cb(monitor: HMONITOR, _hdc: HDC, _rect: *mut RECT, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` points to a `Vec<PhysicalMonitor>` alive during `EnumDisplayMonitors`.
    let out = unsafe { &mut *(lparam.0 as *mut Vec<PhysicalMonitor>) };
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: valid MONITORINFO pointer for `monitor`.
    if unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
        let mut dpi_x = 96u32;
        let mut dpi_y = 96u32;
        // SAFETY: plain DPI query for `monitor`.
        let scale =
            if unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) }.is_ok() && dpi_x > 0 {
                dpi_x as f64 / 96.0
            } else {
                1.0
            };
        let w = (info.rcMonitor.right - info.rcMonitor.left).max(1) as u32;
        let h = (info.rcMonitor.bottom - info.rcMonitor.top).max(1) as u32;
        out.push(PhysicalMonitor {
            left: info.rcMonitor.left,
            top: info.rcMonitor.top,
            width: w,
            height: h,
            scale,
        });
    }
    BOOL(1)
}

fn enumerate_display_layout() -> DisplayLayout {
    let mut raw: Vec<PhysicalMonitor> = Vec::new();
    // SAFETY: callback appends into `raw`, which outlives the call.
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(enum_monitor_cb), LPARAM(&mut raw as *mut _ as isize)) };
    if raw.is_empty() {
        // SAFETY: plain system metrics fallback.
        let (w, h) = unsafe {
            (
                GetSystemMetrics(SM_CXSCREEN).max(1) as u32,
                GetSystemMetrics(SM_CYSCREEN).max(1) as u32,
            )
        };
        raw.push(PhysicalMonitor {
            left: 0,
            top: 0,
            width: w,
            height: h,
            scale: 1.0,
        });
    }
    DisplayLayout::from_physical(&raw)
}

// ---------------------------------------------------------------------------
// Non-activating Esc cancel hook (WH_KEYBOARD_LL, active only while Confirm is up)
// ---------------------------------------------------------------------------

struct EscHookContext {
    model: Arc<Mutex<BuddyModel>>,
    layout: Arc<Mutex<DisplayLayout>>,
}

thread_local! {
    static ESC_HOOK_CTX: RefCell<Option<EscHookContext>> = const { RefCell::new(None) };
}

unsafe extern "system" fn confirm_esc_hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && (wparam.0 as u32 == WM_KEYDOWN || wparam.0 as u32 == WM_SYSKEYDOWN) {
        // SAFETY: for HC_ACTION on WH_KEYBOARD_LL, lparam points to a KBDLLHOOKSTRUCT.
        let k = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let vk = k.vkCode;
        let extra = k.dwExtraInfo;
        ESC_HOOK_CTX.with(|cell| {
            let Ok(guard) = cell.try_borrow() else {
                return;
            };
            let Some(ctx) = guard.as_ref() else {
                return;
            };
            let mut pt = POINT::default();
            // SAFETY: plain cursor position read.
            let _ = unsafe { GetCursorPos(&mut pt) };
            let pointer = ctx
                .layout
                .try_lock()
                .map(|l| l.physical_to_logical(pt.x as f64, pt.y as f64))
                .unwrap_or(Point::ZERO);
            if let Ok(mut model) = ctx.model.try_lock() {
                let _ = model.handle_confirm_key(vk, extra, monotonic_now(), pointer);
            }
        });
    }
    // SAFETY: always pass the event on so Esc-twice KillSwitch & user apps keep receiving keys.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// Top-down 32-bit premultiplied BGRA DIB surface for zero-copy `UpdateLayeredWindow`.
struct LayeredSurface {
    dc: HDC,
    bitmap: HBITMAP,
    old_obj: HGDIOBJ,
    bits: *mut u8,
    width: u32,
    height: u32,
}

impl LayeredSurface {
    fn new(width: u32, height: u32) -> Result<Self, String> {
        let w = width.max(1);
        let h = height.max(1);
        // SAFETY: CreateCompatibleDC(None) creates a memory DC compatible with the screen.
        let dc = unsafe { CreateCompatibleDC(None) };
        if dc.is_invalid() {
            return Err("overlay: CreateCompatibleDC failed".into());
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                // Negative height requests a top-down DIB so row 0 is the top scanline.
                biHeight: -(h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut raw_bits: *mut c_void = std::ptr::null_mut();
        // SAFETY: bmi is fully initialized; raw_bits receives the DIB pixel buffer pointer.
        let bitmap = unsafe { CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut raw_bits, None, 0) }
            .map_err(|e| format!("overlay: CreateDIBSection: {e}"))?;
        if raw_bits.is_null() {
            // SAFETY: clean up newly allocated GDI handles on failure.
            unsafe {
                let _ = DeleteObject(HGDIOBJ(bitmap.0));
                let _ = DeleteDC(dc);
            }
            return Err("overlay: CreateDIBSection returned null bits".into());
        }
        // SAFETY: selects our DIB into the memory DC; restored on Drop.
        let old_obj = unsafe { SelectObject(dc, HGDIOBJ(bitmap.0)) };
        Ok(Self {
            dc,
            bitmap,
            old_obj,
            bits: raw_bits as *mut u8,
            width: w,
            height: h,
        })
    }

    fn pixels_mut(&mut self) -> &mut [u8] {
        let len = (self.width as usize) * (self.height as usize) * 4;
        // SAFETY: `bits` is owned by `self.bitmap` for `len` bytes until Drop.
        unsafe { std::slice::from_raw_parts_mut(self.bits, len) }
    }
}

impl Drop for LayeredSurface {
    fn drop(&mut self) {
        // SAFETY: restore prior GDI object and free bitmap + memory DC once.
        unsafe {
            let _ = SelectObject(self.dc, self.old_obj);
            let _ = DeleteObject(HGDIOBJ(self.bitmap.0));
            let _ = DeleteDC(self.dc);
        }
    }
}

/// Shared runtime configuration toggled from the session / UI thread.
#[derive(Debug, Clone, Copy, Default)]
pub struct OverlayConfig {
    /// Overlay layer role (`Companion` by default; `Drawing` for annotation overlay).
    pub layer: OverlayLayerKind,
    /// Settings > Privacy > "Let the model see Freefall" (default `false` -> excluded).
    pub visible_to_capture: bool,
    /// Settings > Drawings > "Let the model see its drawings".
    pub drawings_visible: bool,
    /// Private mode (`capture == "window"`).
    pub private_mode: bool,
    pub scheme_override: Option<ColorScheme>,
}

struct MonitorWindow {
    hwnd: HWND,
    monitor: DisplayMonitor,
    surface: LayeredSurface,
    canvas: Canvas,
    transparent: bool,
    last_pill_layout: Option<PillLayout>,
    tracking_mouse_leave: bool,
}

/// Deferred Win32 presentation command executed strictly AFTER dropping `HostState` borrows.
struct PresentCommand {
    hwnd: HWND,
    dst: POINT,
    size: SIZE,
    dc: HDC,
    toggle_transparent: Option<bool>,
}

struct HostState {
    instance: HINSTANCE,
    model: Arc<Mutex<BuddyModel>>,
    config: Arc<Mutex<OverlayConfig>>,
    layout: Arc<Mutex<DisplayLayout>>,
    primary_hwnd: Arc<AtomicIsize>,
    on_stop: Option<Arc<dyn Fn() + Send + Sync>>,
    windows: Vec<MonitorWindow>,
    esc_hook: Option<HHOOK>,
    hidden: bool,
    rebuild_pending: bool,
    shutting_down: bool,
}

impl HostState {
    fn current_scheme(&self) -> ColorScheme {
        self.config
            .lock()
            .ok()
            .and_then(|c| c.scheme_override)
            .unwrap_or_else(read_color_scheme)
    }

    fn current_config(&self) -> OverlayConfig {
        self.config.lock().map(|c| *c).unwrap_or_default()
    }

    fn cursor_logical(&self) -> Point {
        let mut pt = POINT::default();
        // SAFETY: plain cursor query.
        let _ = unsafe { GetCursorPos(&mut pt) };
        self.layout
            .lock()
            .map(|l| l.physical_to_logical(pt.x as f64, pt.y as f64))
            .unwrap_or(Point::new(pt.x as f64, pt.y as f64))
    }

    fn find_window_mut(&mut self, hwnd: HWND) -> Option<&mut MonitorWindow> {
        self.windows.iter_mut().find(|w| w.hwnd == hwnd)
    }

    fn find_window(&self, hwnd: HWND) -> Option<&MonitorWindow> {
        self.windows.iter().find(|w| w.hwnd == hwnd)
    }
}

/// Apply `WS_EX_TRANSPARENT` toggle outside any `RefCell` borrow (safe against
/// synchronous `WM_WINDOWPOSCHANGED`/`WM_NCHITTEST` re-entry).
fn apply_transparent_style(hwnd: HWND, transparent: bool) {
    // SAFETY: toggling WS_EX_TRANSPARENT on our own layered window with no RefCell borrowed.
    unsafe {
        let cur = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let next = if transparent {
            cur | (WS_EX_TRANSPARENT.0 as isize)
        } else {
            cur & !(WS_EX_TRANSPARENT.0 as isize)
        };
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next);
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_FRAMECHANGED,
        );
    }
    OwnWindows::shared().set_click_through(hwnd.0 as isize, transparent);
}

fn present_layered(cmd: &PresentCommand) {
    let src = POINT { x: 0, y: 0 };
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    // SAFETY: `cmd.dc` holds a 32-bit premultiplied BGRA DIB sized `cmd.size`;
    // `windows` is never destroyed synchronously while this frame step runs.
    unsafe {
        let _ = UpdateLayeredWindow(
            cmd.hwnd,
            None,
            Some(&cmd.dst),
            Some(&cmd.size),
            Some(cmd.dc),
            Some(&src),
            COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        );
    }
}

/// Synchronize the lightweight `WH_KEYBOARD_LL` Esc cancel hook so it is
/// installed ONLY while a confirmation pill is visible and never leaks.
fn sync_confirm_esc_hook(host: &Rc<RefCell<HostState>>, need_hook: bool) {
    let action: Option<(bool, HINSTANCE, Option<HHOOK>)> = {
        let Ok(h) = host.try_borrow() else {
            return;
        };
        match (need_hook, h.esc_hook) {
            (true, None) => Some((true, h.instance, None)),
            (false, Some(existing)) => Some((false, h.instance, Some(existing))),
            _ => None,
        }
    };
    let Some((install, instance, existing)) = action else {
        return;
    };
    if install {
        // SAFETY: hook runs on this UI thread's message loop and is unhooked on confirm end / hide / shutdown.
        if let Ok(hook) = unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(confirm_esc_hook_proc), Some(instance), 0) }
            && let Ok(mut h) = host.try_borrow_mut()
        {
            if h.hidden || h.shutting_down {
                drop(h);
                // SAFETY: unhook immediately if hidden/shutting down raced.
                unsafe {
                    let _ = UnhookWindowsHookEx(hook);
                }
            } else {
                h.esc_hook = Some(hook);
            }
        }
    } else if let Some(hook) = existing {
        if let Ok(mut h) = host.try_borrow_mut() {
            h.esc_hook = None;
        }
        // SAFETY: unhook our own previously installed hook handle once.
        unsafe {
            let _ = UnhookWindowsHookEx(hook);
        }
    }
}

/// Execute one 60 Hz frame step without holding any `RefCell` borrow across Win32 dispatch calls.
fn run_tick(host: &Rc<RefCell<HostState>>) {
    let now = monotonic_now();
    let a11y = read_accessibility();

    // Phase 1: borrow `HostState`, step model, render every monitor's DIB, and collect Win32 commands.
    let (commands, need_esc_hook) = {
        let Ok(mut h) = host.try_borrow_mut() else {
            return;
        };
        if h.hidden || h.shutting_down {
            return;
        }
        let scheme = h.current_scheme();
        let pointer = h.cursor_logical();

        let mut active_pill: Option<PillLayout> = None;
        let has_confirm;
        let model_arc = Arc::clone(&h.model);
        {
            let Ok(mut model) = model_arc.lock() else {
                return;
            };
            model.reduce_motion = a11y.reduce_motion;
            model.advance(pointer, now);
            for w in &mut h.windows {
                w.canvas.clear();
                let layout = render_overlay_frame(&mut w.canvas, &model, w.monitor.logical.origin(), scheme, a11y);
                w.last_pill_layout = layout;
                if layout.is_some() {
                    active_pill = layout;
                }
            }
            model.pill_rect = active_pill.map(PillLayout::frame);
            // Keep hover-pause accurate even when the pill appears beneath a stationary cursor.
            let over_confirm = matches!(
                active_pill,
                Some(PillLayout::Confirm { frame, .. }) if frame.inset_by(-2.0, -2.0).contains(pointer)
            );
            model.hover_confirm(over_confirm, now);
            has_confirm = model.confirm.is_some();
        }

        // Publish pill hit rect in physical virtual-screen pixels for Win32 click-stack parity.
        let physical_pill = active_pill.map(|l| {
            h.layout
                .lock()
                .map(|dl| dl.logical_rect_to_physical(l.frame()))
                .unwrap_or_else(|_| l.frame())
        });
        OwnWindows::shared().set_pill_rect(physical_pill);

        let mut cmds = Vec::with_capacity(h.windows.len());
        for w in &mut h.windows {
            let over_here = w
                .last_pill_layout
                .is_some_and(|l| l.frame().inset_by(-2.0, -2.0).contains(pointer));
            let want_transparent = !over_here;
            let toggle = (w.transparent != want_transparent).then_some(want_transparent);
            w.transparent = want_transparent;
            w.canvas.write_premul_bgra_into(w.surface.pixels_mut());
            cmds.push(PresentCommand {
                hwnd: w.hwnd,
                dst: POINT {
                    x: w.monitor.physical.left,
                    y: w.monitor.physical.top,
                },
                size: SIZE {
                    cx: w.surface.width as i32,
                    cy: w.surface.height as i32,
                },
                dc: w.surface.dc,
                toggle_transparent: toggle,
            });
        }
        (cmds, has_confirm)
    };
    // `RefMut<HostState>` is now DROPPED before any Win32 call that may dispatch messages.

    sync_confirm_esc_hook(host, need_esc_hook);

    for cmd in &commands {
        if let Some(transparent) = cmd.toggle_transparent {
            apply_transparent_style(cmd.hwnd, transparent);
        }
        present_layered(cmd);
    }
}

fn create_monitor_windows(host: &Rc<RefCell<HostState>>) -> Result<HWND, String> {
    let display_layout = enumerate_display_layout();
    let (instance, cfg, hidden) = {
        let h = host.borrow();
        if let Ok(mut l) = h.layout.lock() {
            *l = display_layout.clone();
        }
        (h.instance, h.current_config(), h.hidden)
    };

    let mut created = Vec::with_capacity(display_layout.monitors.len());
    for m in display_layout.monitors {
        let surface = LayeredSurface::new(m.physical.width, m.physical.height)?;
        // SAFETY: borderless non-activating layered popup window on this UI thread; no RefCell borrowed.
        let hwnd = unsafe {
            CreateWindowExW(
                BASE_EX_STYLE,
                OVERLAY_CLASS,
                w!("Freefall Overlay"),
                WS_POPUP,
                m.physical.left,
                m.physical.top,
                m.physical.width as i32,
                m.physical.height as i32,
                None,
                None,
                Some(instance),
                None,
            )
        }
        .map_err(|e| format!("overlay: CreateWindowExW: {e}"))?;

        let _ = apply_capture_affinity_for_config(hwnd, cfg);
        // Attach a cloned Rc pointer; decremented once on WM_DESTROY.
        let raw_rc = Rc::into_raw(Rc::clone(host)) as isize;
        // SAFETY: GWLP_USERDATA owns this Rc clone until WM_DESTROY.
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw_rc);
        }
        OwnWindows::shared().set_click_through(hwnd.0 as isize, true);

        created.push(MonitorWindow {
            hwnd,
            monitor: m,
            surface,
            canvas: Canvas::with_physical_size(m.physical.width, m.physical.height, m.physical.scale),
            transparent: true,
            last_pill_layout: None,
            tracking_mouse_leave: false,
        });
    }

    let primary = created[0].hwnd;
    let hwnds: Vec<HWND> = created.iter().map(|w| w.hwnd).collect();
    {
        let mut h = host.borrow_mut();
        h.primary_hwnd.store(primary.0 as isize, Ordering::SeqCst);
        h.windows = created;
    }
    // All RefCell borrows are dropped before ShowWindow / SetTimer.
    if !hidden {
        for h in hwnds {
            // SAFETY: shows our own non-activating overlay window.
            unsafe {
                let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            }
        }
        // SAFETY: 60 Hz timer on the primary overlay window drives all monitors in lockstep.
        unsafe {
            SetTimer(Some(primary), TIMER_ID, FRAME_INTERVAL_MS, None);
        }
    }
    Ok(primary)
}

fn destroy_all_windows(host: &Rc<RefCell<HostState>>) {
    sync_confirm_esc_hook(host, false);
    // Drain windows & drop borrow BEFORE calling KillTimer / DestroyWindow so
    // synchronous WM_DESTROY never sees an active RefCell borrow.
    let drained: Vec<MonitorWindow> = {
        let mut h = host.borrow_mut();
        h.primary_hwnd.store(0, Ordering::SeqCst);
        std::mem::take(&mut h.windows)
    };
    if let Some(first) = drained.first() {
        // SAFETY: kills our 60 Hz timer.
        unsafe {
            let _ = KillTimer(Some(first.hwnd), TIMER_ID);
        }
    }
    for w in drained {
        OwnWindows::shared().set_click_through(w.hwnd.0 as isize, false);
        // SAFETY: destroys our own overlay window; WM_DESTROY drops its Rc clone.
        unsafe {
            let _ = DestroyWindow(w.hwnd);
        }
        // `w.surface` drops after DestroyWindow.
    }
    OwnWindows::shared().set_pill_rect(None);
}

fn hide_all_windows(host: &Rc<RefCell<HostState>>) {
    sync_confirm_esc_hook(host, false);
    let (primary, hwnds): (Option<HWND>, Vec<HWND>) = {
        let Ok(mut h) = host.try_borrow_mut() else {
            return;
        };
        h.hidden = true;
        for w in &mut h.windows {
            w.last_pill_layout = None;
        }
        let primary = h.windows.first().map(|w| w.hwnd);
        let hwnds = h.windows.iter().map(|w| w.hwnd).collect();
        (primary, hwnds)
    };
    // Borrow dropped before KillTimer / ShowWindow.
    if let Some(p) = primary {
        // SAFETY: stops 60 Hz ticks so hidden windows never re-publish phantom pill rects.
        unsafe {
            let _ = KillTimer(Some(p), TIMER_ID);
        }
    }
    OwnWindows::shared().set_pill_rect(None);
    for h in hwnds {
        // SAFETY: hides our own overlay window.
        unsafe {
            let _ = ShowWindow(h, SW_HIDE);
        }
    }
}

fn show_all_windows(host: &Rc<RefCell<HostState>>) {
    let (primary, hwnds): (Option<HWND>, Vec<HWND>) = {
        let Ok(mut h) = host.try_borrow_mut() else {
            return;
        };
        if h.shutting_down {
            return;
        }
        h.hidden = false;
        let primary = h.windows.first().map(|w| w.hwnd);
        let hwnds = h.windows.iter().map(|w| w.hwnd).collect();
        (primary, hwnds)
    };
    // Borrow dropped before ShowWindow / SetTimer.
    for h in hwnds {
        // SAFETY: restores our own non-activating overlay window.
        unsafe {
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
        }
    }
    if let Some(p) = primary {
        // SAFETY: restarts 60 Hz frame ticks.
        unsafe {
            SetTimer(Some(p), TIMER_ID, FRAME_INTERVAL_MS, None);
        }
    }
    run_tick(host);
}

unsafe extern "system" fn overlay_wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: GWLP_USERDATA holds an Rc<RefCell<HostState>> installed right after CreateWindowExW.
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const RefCell<HostState>;
    if ptr.is_null() {
        // SAFETY: default processing before userdata is installed.
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    // Clone the Rc temporarily without consuming the window's stored reference.
    // SAFETY: `ptr` came from `Rc::into_raw` and remains valid until `WM_DESTROY`.
    let host = unsafe {
        Rc::increment_strong_count(ptr);
        Rc::from_raw(ptr)
    };

    // Strict injected-input guard: NEVER let Freefall's own EVENT_TAG input reach the pill.
    let kind = OverlayInputKind::from_wm(msg);
    // SAFETY: plain read of current message's dwExtraInfo.
    let extra = unsafe { GetMessageExtraInfo() }.0 as usize;
    if drops_injected(kind, extra) {
        return LRESULT(0);
    }

    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_TIMER if wparam.0 == TIMER_ID => {
            run_tick(&host);
            LRESULT(0)
        }
        WM_APP_REFRESH_AFFINITY => {
            let (cfg, hwnds): (OverlayConfig, Vec<HWND>) = match host.try_borrow() {
                Ok(h) => (h.current_config(), h.windows.iter().map(|w| w.hwnd).collect()),
                Err(_) => return LRESULT(0),
            };
            for h in hwnds {
                let _ = apply_capture_affinity_for_config(h, cfg);
            }
            LRESULT(0)
        }
        WM_APP_HIDE => {
            hide_all_windows(&host);
            LRESULT(0)
        }
        WM_APP_SHOW => {
            show_all_windows(&host);
            LRESULT(0)
        }
        WM_DISPLAYCHANGE | WM_DPICHANGED => {
            // Defer rebuild asynchronously so synchronous WM_DPICHANGED inside SetWindowPos never re-enters destroy.
            let post_target = match host.try_borrow_mut() {
                Ok(mut h) if !h.shutting_down && !h.rebuild_pending => {
                    h.rebuild_pending = true;
                    h.windows.first().map(|w| w.hwnd).unwrap_or(hwnd)
                }
                _ => return LRESULT(0),
            };
            // SAFETY: posts deferred rebuild to our own overlay window.
            unsafe {
                let _ = PostMessageW(Some(post_target), WM_APP_REBUILD, WPARAM(0), LPARAM(0));
            }
            LRESULT(0)
        }
        WM_APP_REBUILD => {
            let should_rebuild = match host.try_borrow_mut() {
                Ok(mut h) => {
                    h.rebuild_pending = false;
                    !h.shutting_down
                }
                Err(_) => false,
            };
            if should_rebuild {
                destroy_all_windows(&host);
                let _ = create_monitor_windows(&host);
            }
            LRESULT(0)
        }
        WM_APP_SHUTDOWN | WM_CLOSE => {
            if let Ok(mut h) = host.try_borrow_mut() {
                h.shutting_down = true;
            }
            destroy_all_windows(&host);
            // SAFETY: ends the overlay UI thread loop cleanly after every window is destroyed.
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        WM_NCHITTEST => {
            let sx = (lparam.0 & 0xFFFF) as i16 as i32;
            let sy = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let interactive = match host.try_borrow() {
                Ok(h) if !h.hidden => h.find_window(hwnd).is_some_and(|w| {
                    let pt = w.monitor.physical_to_logical(sx as f64, sy as f64);
                    w.last_pill_layout
                        .is_some_and(|l| l.frame().inset_by(-2.0, -2.0).contains(pt))
                }),
                _ => false,
            } && !InjectedInput::shared().is_posting();
            LRESULT(if interactive {
                HTCLIENT as isize
            } else {
                HTTRANSPARENT as isize
            })
        }
        WM_MOUSEMOVE => {
            let cx = (lparam.0 & 0xFFFF) as i16 as i32;
            let cy = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let (need_track, over_confirm, model) = match host.try_borrow_mut() {
                Ok(mut h) => {
                    let model = Arc::clone(&h.model);
                    let (need_track, over_confirm) = if let Some(w) = h.find_window_mut(hwnd) {
                        let need_track = !w.tracking_mouse_leave;
                        let pt = w.monitor.physical_to_logical(
                            (w.monitor.physical.left + cx) as f64,
                            (w.monitor.physical.top + cy) as f64,
                        );
                        let over = matches!(
                            w.last_pill_layout,
                            Some(PillLayout::Confirm { frame, .. }) if frame.inset_by(-2.0, -2.0).contains(pt)
                        );
                        (need_track, over)
                    } else {
                        (false, false)
                    };
                    (need_track, over_confirm, model)
                }
                Err(_) => return LRESULT(0),
            };
            if need_track {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                // SAFETY: valid TRACKMOUSEEVENT struct; no RefCell borrowed.
                if unsafe { TrackMouseEvent(&mut tme) }.is_ok()
                    && let Ok(mut h) = host.try_borrow_mut()
                    && let Some(w) = h.find_window_mut(hwnd)
                {
                    w.tracking_mouse_leave = true;
                }
            }
            if let Ok(mut m) = model.lock() {
                m.hover_confirm(over_confirm, monotonic_now());
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            let model = match host.try_borrow_mut() {
                Ok(mut h) => {
                    if let Some(w) = h.find_window_mut(hwnd) {
                        w.tracking_mouse_leave = false;
                    }
                    Arc::clone(&h.model)
                }
                Err(_) => return LRESULT(0),
            };
            if let Ok(mut m) = model.lock() {
                m.hover_confirm(false, monotonic_now());
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let cx = (lparam.0 & 0xFFFF) as i16 as i32;
            let cy = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let now = monotonic_now();
            let (pt, hit, model, on_stop) = match host.try_borrow() {
                Ok(h) => {
                    let (pt, hit) = match h.find_window(hwnd) {
                        Some(w) => {
                            let pt = w.monitor.physical_to_logical(
                                (w.monitor.physical.left + cx) as f64,
                                (w.monitor.physical.top + cy) as f64,
                            );
                            let hit = w.last_pill_layout.and_then(|l| BuddyModel::hit_test_pill(l, pt));
                            (pt, hit)
                        }
                        None => (Point::ZERO, None),
                    };
                    (pt, hit, Arc::clone(&h.model), h.on_stop.clone())
                }
                Err(_) => return LRESULT(0),
            };
            match hit {
                Some(PillHit::ConfirmCancel) => {
                    if let Ok(mut m) = model.lock() {
                        let _ = m.answer_confirm(false, ConfirmSource::Click, now, None, pt);
                    }
                }
                Some(PillHit::ConfirmNow) => {
                    let reason = live_injected_reason(Some(extra as i64), InjectedInput::shared(), now);
                    if let Ok(mut m) = model.lock() {
                        let _ = m.answer_confirm(true, ConfirmSource::Click, now, reason, pt);
                    }
                }
                Some(PillHit::LabelStop) => {
                    if let Some(cb) = on_stop {
                        cb();
                    }
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let now = monotonic_now();
            let (pt, model) = match host.try_borrow() {
                Ok(h) => (h.cursor_logical(), Arc::clone(&h.model)),
                Err(_) => return LRESULT(0),
            };
            if let Ok(mut m) = model.lock() {
                let _ = m.handle_confirm_key(wparam.0 as u32, extra, now, pt);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            OwnWindows::shared().set_click_through(hwnd.0 as isize, false);
            // SAFETY: detach GWLP_USERDATA and release the window's own Rc reference once.
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Rc::from_raw(ptr));
            }
            LRESULT(0)
        }
        // SAFETY: default Win32 handling for all other messages.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

/// Handle to a running 60 Hz Win32 Per-Monitor-V2 layered overlay thread.
pub struct WinOverlay {
    primary_hwnd: Arc<AtomicIsize>,
    thread_id: u32,
    pub model: Arc<Mutex<BuddyModel>>,
    config: Arc<Mutex<OverlayConfig>>,
    layout: Arc<Mutex<DisplayLayout>>,
}

impl WinOverlay {
    /// Start the Per-Monitor-V2 60 Hz layered overlay windows on a dedicated UI thread.
    pub fn start(
        model: Arc<Mutex<BuddyModel>>,
        config: OverlayConfig,
        on_stop: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Result<Self, String> {
        let cfg = Arc::new(Mutex::new(config));
        let layout = Arc::new(Mutex::new(DisplayLayout { monitors: Vec::new() }));
        let primary_hwnd = Arc::new(AtomicIsize::new(0));
        let model_bg = Arc::clone(&model);
        let cfg_bg = Arc::clone(&cfg);
        let layout_bg = Arc::clone(&layout);
        let primary_bg = Arc::clone(&primary_hwnd);
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<u32, String>>();

        std::thread::Builder::new()
            .name("freefall-buddy-overlay".into())
            .spawn(move || {
                // Register thread-local Esc hook context (holds Arcs, never HostState RefCell).
                ESC_HOOK_CTX.with(|cell| {
                    *cell.borrow_mut() = Some(EscHookContext {
                        model: Arc::clone(&model_bg),
                        layout: Arc::clone(&layout_bg),
                    });
                });

                // SAFETY: Per-Monitor-V2 DPI awareness + Win32 window class + message loop on this thread.
                unsafe {
                    let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
                    let Ok(module) = GetModuleHandleW(None) else {
                        ESC_HOOK_CTX.with(|c| *c.borrow_mut() = None);
                        let _ = ready_tx.send(Err("overlay: GetModuleHandleW failed".into()));
                        return;
                    };
                    let instance = HINSTANCE(module.0);
                    let wc = WNDCLASSEXW {
                        cbSize: size_of::<WNDCLASSEXW>() as u32,
                        lpfnWndProc: Some(overlay_wndproc),
                        hInstance: instance,
                        lpszClassName: OVERLAY_CLASS,
                        ..Default::default()
                    };
                    let _ = RegisterClassExW(&wc);

                    let host = Rc::new(RefCell::new(HostState {
                        instance,
                        model: model_bg,
                        config: cfg_bg,
                        layout: layout_bg,
                        primary_hwnd: primary_bg,
                        on_stop,
                        windows: Vec::new(),
                        esc_hook: None,
                        hidden: false,
                        rebuild_pending: false,
                        shutting_down: false,
                    }));

                    if let Err(e) = create_monitor_windows(&host) {
                        destroy_all_windows(&host);
                        ESC_HOOK_CTX.with(|c| *c.borrow_mut() = None);
                        let _ = ready_tx.send(Err(e));
                        return;
                    }
                    let _ = ready_tx.send(Ok(GetCurrentThreadId()));

                    let mut msg = MSG::default();
                    while hooks::pumped(GetMessageW(&mut msg, None, 0, 0).0) == Pumped::Message {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    destroy_all_windows(&host);
                }

                ESC_HOOK_CTX.with(|c| *c.borrow_mut() = None);
            })
            .map_err(|e| format!("overlay: spawn thread: {e}"))?;

        let thread_id = ready_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .map_err(|_| "overlay: window thread did not start")??;

        Ok(Self {
            primary_hwnd,
            thread_id,
            model,
            config: cfg,
            layout,
        })
    }

    pub fn primary_hwnd_raw(&self) -> isize {
        self.primary_hwnd.load(Ordering::SeqCst)
    }

    pub fn thread_id(&self) -> u32 {
        self.thread_id
    }

    fn post_primary(&self, msg: u32) {
        let raw = self.primary_hwnd_raw();
        if raw == 0 {
            return;
        }
        // SAFETY: posts control message to our currently live primary overlay window.
        unsafe {
            let _ = PostMessageW(Some(HWND(raw as *mut c_void)), msg, WPARAM(0), LPARAM(0));
        }
    }

    /// Toggle Settings > Privacy > "Let the model see Freefall" for a Companion overlay.
    pub fn set_visible_to_capture(&self, visible: bool) {
        if let Ok(mut cfg) = self.config.lock() {
            cfg.visible_to_capture = visible;
        }
        self.post_primary(WM_APP_REFRESH_AFFINITY);
    }

    /// Update drawing-layer capture visibility (`WDA_EXCLUDEFROMCAPTURE` unless
    /// `drawings_visible && !private_mode`). Does NOT unhide a Companion overlay
    /// whose `visible_to_capture` is `false`.
    pub fn set_capture_visibility(&self, drawings_visible: bool, private_mode: bool) {
        if let Ok(mut cfg) = self.config.lock() {
            cfg.drawings_visible = drawings_visible;
            cfg.private_mode = private_mode;
        }
        self.post_primary(WM_APP_REFRESH_AFFINITY);
    }

    /// Forward a raw key event (e.g. from the global user-input monitor) to the
    /// confirmation pill: drops `EVENT_TAG`, cancels on `VK_ESCAPE`, never approves on `VK_RETURN`.
    pub fn handle_key_event(&self, vk: u32, extra_info: usize) -> ConfirmKeyOutcome {
        let mut pt = POINT::default();
        // SAFETY: plain cursor query.
        let _ = unsafe { GetCursorPos(&mut pt) };
        let pointer = self
            .layout
            .lock()
            .map(|l| l.physical_to_logical(pt.x as f64, pt.y as f64))
            .unwrap_or(Point::ZERO);
        match self.model.lock() {
            Ok(mut m) => m.handle_confirm_key(vk, extra_info, monotonic_now(), pointer),
            Err(_) => ConfirmKeyOutcome::Ignored,
        }
    }

    /// Hide all overlay windows, pause the 60 Hz timer, and clear `OwnWindows` pill rects.
    pub fn hide(&self) {
        self.post_primary(WM_APP_HIDE);
    }

    /// Show all overlay windows and resume the 60 Hz timer.
    pub fn show(&self) {
        self.post_primary(WM_APP_SHOW);
    }

    /// Compute the active pill layout for the current model state on `screen`.
    pub fn pill_layout(&self, screen: Rect) -> Option<PillLayout> {
        self.model.lock().ok()?.pill_layout_with(screen, measure_text)
    }
}

impl Drop for WinOverlay {
    fn drop(&mut self) {
        self.post_primary(WM_APP_SHUTDOWN);
    }
}
