//! Win32 60 Hz Per-Monitor-V2 layered overlay window host.
//!
//! Creates one top-most, borderless, non-activating layered window per display
//! (`WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`)
//! updated at 60 Hz via `UpdateLayeredWindow` with premultiplied BGRA pixels.
//!
//! Security & privacy invariants:
//! - Click-through everywhere except over an active confirmation or label pill;
//!   `WS_EX_TRANSPARENT` and `WM_NCHITTEST` toggle dynamically and stay in sync
//!   with [`crate::overlay::OwnWindows`].
//! - Any keyboard or mouse message carrying [`crate::overlay::EVENT_TAG`]
//!   (`0x05C7_D1FE`) is dropped in `WndProc`; approvals also enforce
//!   [`crate::overlay::InjectedInput`] (`posting + 0.3 s`) and
//!   [`crate::overlay::APPROVE_SETTLE_SECS`] (`0.5 s`), and `Return` never
//!   approves a confirmation pill.
//! - Calls `SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)` unless
//!   `drawings_visible && !private_mode`.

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
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWL_EXSTYLE, GWLP_USERDATA, GetCursorPos,
    GetMessageExtraInfo, GetMessageW, GetSystemMetrics, GetWindowLongPtrW, HTCLIENT, HTTRANSPARENT, HWND_TOPMOST,
    KillTimer, MA_NOACTIVATE, MSG, PostMessageW, PostQuitMessage, RegisterClassExW, SM_CXSCREEN, SM_CYSCREEN,
    SPI_GETCLIENTAREAANIMATION, SPI_GETHIGHCONTRAST, SW_HIDE, SW_SHOWNOACTIVATE, SWP_FRAMECHANGED, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SetTimer, SetWindowDisplayAffinity, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, SystemParametersInfoW, TranslateMessage, ULW_ALPHA, UpdateLayeredWindow,
    WDA_EXCLUDEFROMCAPTURE, WDA_NONE, WINDOW_DISPLAY_AFFINITY, WINDOW_EX_STYLE, WM_APP, WM_CLOSE, WM_DESTROY,
    WM_DISPLAYCHANGE, WM_DPICHANGED, WM_KEYDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_NCHITTEST, WM_TIMER,
    WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::{BOOL, PCWSTR, w};

use crate::hooks::{self, Pumped};
use crate::overlay::model::{
    BuddyModel, ConfirmSource, InjectedInput, OverlayInputKind, OwnWindows, PillHit, PillLayout, drops_injected,
    live_injected_reason, monotonic_now, should_exclude_from_capture,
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
const WM_APP_SHUTDOWN: u32 = WM_APP + 3;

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

/// Apply `SetWindowDisplayAffinity` to `hwnd`: uses `WDA_EXCLUDEFROMCAPTURE`
/// unless `drawings_visible && !private_mode`.
pub fn apply_capture_affinity(hwnd: HWND, drawings_visible: bool, private_mode: bool) -> Result<(), String> {
    let affinity: WINDOW_DISPLAY_AFFINITY = if should_exclude_from_capture(drawings_visible, private_mode) {
        WDA_EXCLUDEFROMCAPTURE
    } else {
        WDA_NONE
    };
    // SAFETY: `hwnd` is our own top-level layered overlay window.
    unsafe { SetWindowDisplayAffinity(hwnd, affinity) }.map_err(|e| format!("overlay: display affinity: {e}"))
}

#[derive(Debug, Clone, Copy)]
struct MonitorRect {
    left: i32,
    top: i32,
    width: u32,
    height: u32,
    scale: f64,
}

impl MonitorRect {
    fn logical_origin(self) -> Point {
        Point::new(self.left as f64 / self.scale, self.top as f64 / self.scale)
    }

    fn contains_physical(self, px: i32, py: i32) -> bool {
        px >= self.left && px < self.left + self.width as i32 && py >= self.top && py < self.top + self.height as i32
    }

    fn physical_to_dip(self, px: i32, py: i32) -> Point {
        Point::new(px as f64 / self.scale, py as f64 / self.scale)
    }
}

unsafe extern "system" fn enum_monitor_cb(monitor: HMONITOR, _hdc: HDC, _rect: *mut RECT, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` points to a `Vec<MonitorRect>` alive during `EnumDisplayMonitors`.
    let out = unsafe { &mut *(lparam.0 as *mut Vec<MonitorRect>) };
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
        out.push(MonitorRect {
            left: info.rcMonitor.left,
            top: info.rcMonitor.top,
            width: w,
            height: h,
            scale,
        });
    }
    BOOL(1)
}

fn enumerate_monitors() -> Vec<MonitorRect> {
    let mut monitors: Vec<MonitorRect> = Vec::new();
    // SAFETY: callback appends into `monitors`, which outlives the call.
    let _ = unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(enum_monitor_cb),
            LPARAM(&mut monitors as *mut _ as isize),
        )
    };
    if !monitors.is_empty() {
        return monitors;
    }
    // SAFETY: plain system metrics fallback.
    let (w, h) = unsafe {
        (
            GetSystemMetrics(SM_CXSCREEN).max(1) as u32,
            GetSystemMetrics(SM_CYSCREEN).max(1) as u32,
        )
    };
    vec![MonitorRect {
        left: 0,
        top: 0,
        width: w,
        height: h,
        scale: 1.0,
    }]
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
    pub drawings_visible: bool,
    pub private_mode: bool,
    pub scheme_override: Option<ColorScheme>,
}

struct MonitorWindow {
    hwnd: HWND,
    monitor: MonitorRect,
    surface: LayeredSurface,
    canvas: Canvas,
    transparent: bool,
    last_pill_layout: Option<PillLayout>,
    tracking_mouse_leave: bool,
}

impl MonitorWindow {
    fn set_transparent(&mut self, transparent: bool) {
        if self.transparent == transparent {
            return;
        }
        self.transparent = transparent;
        // SAFETY: toggling WS_EX_TRANSPARENT on our own layered window.
        unsafe {
            let cur = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
            let next = if transparent {
                cur | (WS_EX_TRANSPARENT.0 as isize)
            } else {
                cur & !(WS_EX_TRANSPARENT.0 as isize)
            };
            SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, next);
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_FRAMECHANGED,
            );
        }
        OwnWindows::shared().set_click_through(self.hwnd.0 as isize, transparent);
    }

    fn present(&mut self) {
        self.canvas.write_premul_bgra_into(self.surface.pixels_mut());
        let dst = POINT {
            x: self.monitor.left,
            y: self.monitor.top,
        };
        let sz = SIZE {
            cx: self.surface.width as i32,
            cy: self.surface.height as i32,
        };
        let src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        // SAFETY: `self.surface.dc` holds a 32-bit premultiplied BGRA DIB sized `sz`.
        unsafe {
            let _ = UpdateLayeredWindow(
                self.hwnd,
                None,
                Some(&dst),
                Some(&sz),
                Some(self.surface.dc),
                Some(&src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
        }
    }
}

struct HostState {
    instance: HINSTANCE,
    model: Arc<Mutex<BuddyModel>>,
    config: Arc<Mutex<OverlayConfig>>,
    primary_hwnd: Arc<AtomicIsize>,
    on_stop: Option<Arc<dyn Fn() + Send + Sync>>,
    windows: Vec<MonitorWindow>,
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

    fn cursor_dip(&self) -> Point {
        let mut pt = POINT::default();
        // SAFETY: plain cursor query.
        let _ = unsafe { GetCursorPos(&mut pt) };
        let monitor = self
            .windows
            .iter()
            .find(|w| w.monitor.contains_physical(pt.x, pt.y))
            .or_else(|| self.windows.first())
            .map(|w| w.monitor);
        match monitor {
            Some(m) => m.physical_to_dip(pt.x, pt.y),
            None => Point::new(pt.x as f64, pt.y as f64),
        }
    }

    fn tick(&mut self) {
        let now = monotonic_now();
        let a11y = read_accessibility();
        let scheme = self.current_scheme();
        let pointer = self.cursor_dip();

        let mut active_pill: Option<PillLayout> = None;
        {
            let Ok(mut model) = self.model.lock() else {
                return;
            };
            model.reduce_motion = a11y.reduce_motion;
            model.advance(pointer, now);
            for w in &mut self.windows {
                w.canvas.clear();
                let layout = render_overlay_frame(&mut w.canvas, &model, w.monitor.logical_origin(), scheme, a11y);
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
        }

        let pill_rect = active_pill.map(PillLayout::frame);
        OwnWindows::shared().set_pill_rect(pill_rect);

        for w in &mut self.windows {
            let over_here = w
                .last_pill_layout
                .is_some_and(|l| l.frame().inset_by(-2.0, -2.0).contains(pointer));
            w.set_transparent(!over_here);
            w.present();
        }
    }

    fn refresh_affinity(&self) {
        let (drawings_visible, private_mode) = self
            .config
            .lock()
            .map(|c| (c.drawings_visible, c.private_mode))
            .unwrap_or((false, true));
        for w in &self.windows {
            let _ = apply_capture_affinity(w.hwnd, drawings_visible, private_mode);
        }
    }

    fn hide_all(&self) {
        for w in &self.windows {
            // SAFETY: hides our own overlay window.
            unsafe {
                let _ = ShowWindow(w.hwnd, SW_HIDE);
            }
        }
        OwnWindows::shared().set_pill_rect(None);
    }

    fn find_window_mut(&mut self, hwnd: HWND) -> Option<&mut MonitorWindow> {
        self.windows.iter_mut().find(|w| w.hwnd == hwnd)
    }

    fn find_window(&self, hwnd: HWND) -> Option<&MonitorWindow> {
        self.windows.iter().find(|w| w.hwnd == hwnd)
    }
}

fn create_monitor_windows(host: &Rc<RefCell<HostState>>) -> Result<HWND, String> {
    let monitors = enumerate_monitors();
    let (instance, drawings_visible, private_mode) = {
        let h = host.borrow();
        let (dv, pm) = h
            .config
            .lock()
            .map(|c| (c.drawings_visible, c.private_mode))
            .unwrap_or((false, true));
        (h.instance, dv, pm)
    };

    let mut created = Vec::with_capacity(monitors.len());
    for m in monitors {
        let surface = LayeredSurface::new(m.width, m.height)?;
        // SAFETY: borderless non-activating layered popup window on this UI thread.
        let hwnd = unsafe {
            CreateWindowExW(
                BASE_EX_STYLE,
                OVERLAY_CLASS,
                w!("Freefall Overlay"),
                WS_POPUP,
                m.left,
                m.top,
                m.width as i32,
                m.height as i32,
                None,
                None,
                Some(instance),
                None,
            )
        }
        .map_err(|e| format!("overlay: CreateWindowExW: {e}"))?;

        let _ = apply_capture_affinity(hwnd, drawings_visible, private_mode);
        // Attach a cloned Rc pointer; decremented on WM_DESTROY.
        let raw_rc = Rc::into_raw(Rc::clone(host)) as isize;
        // SAFETY: GWLP_USERDATA owns this Rc clone until WM_DESTROY.
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw_rc);
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        OwnWindows::shared().set_click_through(hwnd.0 as isize, true);

        created.push(MonitorWindow {
            hwnd,
            monitor: m,
            surface,
            canvas: Canvas::with_physical_size(m.width, m.height, m.scale),
            transparent: true,
            last_pill_layout: None,
            tracking_mouse_leave: false,
        });
    }

    let primary = created[0].hwnd;
    {
        let mut h = host.borrow_mut();
        h.primary_hwnd.store(primary.0 as isize, Ordering::SeqCst);
        h.windows = created;
    }
    // SAFETY: 60 Hz timer on the primary overlay window drives all monitors in lockstep.
    unsafe {
        SetTimer(Some(primary), TIMER_ID, FRAME_INTERVAL_MS, None);
    }
    Ok(primary)
}

fn destroy_all_windows(host: &Rc<RefCell<HostState>>) {
    let hwnds: Vec<HWND> = {
        let mut h = host.borrow_mut();
        h.primary_hwnd.store(0, Ordering::SeqCst);
        h.windows.drain(..).map(|w| w.hwnd).collect()
    };
    if let Some(&first) = hwnds.first() {
        // SAFETY: kills our 60 Hz timer.
        unsafe {
            let _ = KillTimer(Some(first), TIMER_ID);
        }
    }
    for h in hwnds {
        OwnWindows::shared().set_click_through(h.0 as isize, false);
        // SAFETY: destroys our own overlay window; WM_DESTROY drops its Rc clone.
        unsafe {
            let _ = DestroyWindow(h);
        }
    }
    OwnWindows::shared().set_pill_rect(None);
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
            host.borrow_mut().tick();
            LRESULT(0)
        }
        WM_APP_REFRESH_AFFINITY => {
            host.borrow().refresh_affinity();
            LRESULT(0)
        }
        WM_APP_HIDE => {
            host.borrow().hide_all();
            LRESULT(0)
        }
        WM_APP_SHUTDOWN => {
            host.borrow_mut().shutting_down = true;
            destroy_all_windows(&host);
            // SAFETY: ends the overlay UI thread loop cleanly after every window is destroyed.
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        WM_DISPLAYCHANGE | WM_DPICHANGED => {
            if !host.borrow().shutting_down {
                destroy_all_windows(&host);
                let _ = create_monitor_windows(&host);
            }
            LRESULT(0)
        }
        WM_NCHITTEST => {
            let sx = (lparam.0 & 0xFFFF) as i16 as i32;
            let sy = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let interactive = {
                let h = host.borrow();
                h.find_window(hwnd).is_some_and(|w| {
                    let pt = w.monitor.physical_to_dip(sx, sy);
                    w.last_pill_layout
                        .is_some_and(|l| l.frame().inset_by(-2.0, -2.0).contains(pt))
                })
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
            let over_confirm = {
                let mut h = host.borrow_mut();
                if let Some(w) = h.find_window_mut(hwnd) {
                    if !w.tracking_mouse_leave {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        // SAFETY: valid TRACKMOUSEEVENT struct for our own window.
                        if unsafe { TrackMouseEvent(&mut tme) }.is_ok() {
                            w.tracking_mouse_leave = true;
                        }
                    }
                    let pt = w.monitor.physical_to_dip(w.monitor.left + cx, w.monitor.top + cy);
                    matches!(
                        w.last_pill_layout,
                        Some(PillLayout::Confirm { frame, .. }) if frame.inset_by(-2.0, -2.0).contains(pt)
                    )
                } else {
                    false
                }
            };
            if let Ok(mut m) = host.borrow().model.lock() {
                m.hover_confirm(over_confirm, monotonic_now());
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            if let Some(w) = host.borrow_mut().find_window_mut(hwnd) {
                w.tracking_mouse_leave = false;
            }
            if let Ok(mut m) = host.borrow().model.lock() {
                m.hover_confirm(false, monotonic_now());
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let cx = (lparam.0 & 0xFFFF) as i16 as i32;
            let cy = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let now = monotonic_now();
            let (pt, hit, model, on_stop) = {
                let h = host.borrow();
                let (pt, hit) = match h.find_window(hwnd) {
                    Some(w) => {
                        let pt = w.monitor.physical_to_dip(w.monitor.left + cx, w.monitor.top + cy);
                        let hit = w.last_pill_layout.and_then(|l| BuddyModel::hit_test_pill(l, pt));
                        (pt, hit)
                    }
                    None => (Point::ZERO, None),
                };
                (pt, hit, Arc::clone(&h.model), h.on_stop.clone())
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
            let (pt, model) = {
                let h = host.borrow();
                (h.cursor_dip(), Arc::clone(&h.model))
            };
            if let Ok(mut m) = model.lock() {
                let _ = m.handle_confirm_key(wparam.0 as u32, extra, now, pt);
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            host.borrow_mut().shutting_down = true;
            destroy_all_windows(&host);
            // SAFETY: ends the overlay UI thread loop cleanly.
            unsafe { PostQuitMessage(0) };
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
}

impl WinOverlay {
    /// Start the Per-Monitor-V2 60 Hz layered overlay windows on a dedicated UI thread.
    pub fn start(
        model: Arc<Mutex<BuddyModel>>,
        config: OverlayConfig,
        on_stop: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Result<Self, String> {
        let cfg = Arc::new(Mutex::new(config));
        let primary_hwnd = Arc::new(AtomicIsize::new(0));
        let model_bg = Arc::clone(&model);
        let cfg_bg = Arc::clone(&cfg);
        let primary_bg = Arc::clone(&primary_hwnd);
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<u32, String>>();

        std::thread::Builder::new()
            .name("freefall-buddy-overlay".into())
            .spawn(move || {
                // SAFETY: Per-Monitor-V2 DPI awareness + Win32 window class + message loop on this thread.
                unsafe {
                    let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
                    let Ok(module) = GetModuleHandleW(None) else {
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
                        primary_hwnd: primary_bg,
                        on_stop,
                        windows: Vec::new(),
                        shutting_down: false,
                    }));

                    if let Err(e) = create_monitor_windows(&host) {
                        destroy_all_windows(&host);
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

    /// Update capture visibility (`WDA_EXCLUDEFROMCAPTURE` unless `drawings_visible && !private_mode`).
    pub fn set_capture_visibility(&self, drawings_visible: bool, private_mode: bool) {
        if let Ok(mut cfg) = self.config.lock() {
            cfg.drawings_visible = drawings_visible;
            cfg.private_mode = private_mode;
        }
        self.post_primary(WM_APP_REFRESH_AFFINITY);
    }

    /// Hide all overlay windows without destroying them.
    pub fn hide(&self) {
        self.post_primary(WM_APP_HIDE);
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
