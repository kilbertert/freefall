//! Reusable native Win32 + Direct2D/GDI + Windows 11 DWM window host for all
//! Freefall desktop windows (Popover 360px, Disclosure 480×250, Onboarding
//! 720×700, Settings 700×520, History 780×520).
//!
//! Features:
//! - Windows 11 DWM rounded corners (`DWMWA_WINDOW_CORNER_PREFERENCE`)
//! - Live immersive dark titlebar sync (`DWMWA_USE_IMMERSIVE_DARK_MODE` via
//!   `HKCU\...\Themes\Personalize\AppsUseLightTheme` + `WM_SETTINGCHANGE`)
//! - Borderless transient popup mode (Command Box) and standard utility windows
//! - Per-Monitor-V2 DPI scaling (`WM_DPICHANGED`, `GetDpiForWindow`)
//! - Direct2D hardware-accelerated presentation with automatic GDI DIB fallback
//! - Mouse move/hover/click/wheel, Tab focus, Esc dismiss, clipboard shortcuts
//!   (`Ctrl+V/C/X/A/Z/Y`), and native IME composition input.

use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use windows::Win32::Foundation::{GlobalFree, HWND, LPARAM, LRESULT, POINT, RECT, TRUE, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR, D2D1_BITMAP_PROPERTIES,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_PRESENT_OPTIONS_IMMEDIATELY,
    D2D1_RENDER_TARGET_PROPERTIES, D2D1CreateFactory, ID2D1Bitmap, ID2D1Factory, ID2D1HwndRenderTarget,
};
use windows::Win32::Graphics::Dwm::{
    DWM_WINDOW_CORNER_PREFERENCE, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND,
    DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS, DeleteObject,
    EndPaint, EnumDisplayMonitors, GetMonitorInfoW, HALFTONE, HBITMAP, HDC, HMONITOR, InvalidateRect, MONITORINFO,
    PAINTSTRUCT, SRCCOPY, ScreenToClient, SetBrushOrgEx, SetStretchBltMode, StretchDIBits,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, VK_CONTROL, VK_ESCAPE, VK_MENU, VK_RETURN, VK_SHIFT, VK_TAB,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_DBLCLKS, CS_HREDRAW, CS_VREDRAW, CreateIconIndirect, CreateWindowExW, DefWindowProcW, DestroyIcon,
    DestroyWindow, DispatchMessageW, GWLP_USERDATA, GetClientRect, GetMessageW, HICON, ICON_BIG, ICON_SMALL, ICONINFO,
    IDC_ARROW, IsWindow, LoadCursorW, MSG, PostQuitMessage, RegisterClassExW, SPI_GETCLIENTAREAANIMATION,
    SPI_GETHIGHCONTRAST, SW_HIDE, SW_SHOW, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SendMessageW, SetForegroundWindow, SetWindowDisplayAffinity,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, SystemParametersInfoW, TranslateMessage, WA_INACTIVE,
    WDA_EXCLUDEFROMCAPTURE, WDA_NONE, WINDOW_EX_STYLE, WINDOW_STYLE, WM_ACTIVATE, WM_CHAR, WM_CLOSE, WM_DESTROY,
    WM_DPICHANGED, WM_ERASEBKGND, WM_IME_COMPOSITION, WM_IME_ENDCOMPOSITION, WM_IME_STARTCOMPOSITION, WM_KEYDOWN,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCREATE, WM_NCDESTROY, WM_PAINT, WM_PRINTCLIENT,
    WM_RBUTTONDOWN, WM_RBUTTONUP, WM_SETICON, WM_SETTINGCHANGE, WM_SIZE, WNDCLASSEXW, WS_CAPTION, WS_CLIPCHILDREN,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_OVERLAPPEDWINDOW, WS_POPUP, WS_SYSMENU,
    WS_THICKFRAME,
};
use windows::core::{BOOL, HSTRING, PCWSTR};

use crate::overlay::render::LatencyTracker;
pub use crate::overlay::render::{HidpiPresentation, WindowPaintSnapshot, compute_hidpi_presentation};
use crate::ui::canvas::{Canvas, Point, Rect};
use crate::ui::disclosure::{DISCLOSURE_HEIGHT, DISCLOSURE_WIDTH};
use crate::ui::popover::CommandBox;
use crate::ui::theme::{Accessibility, BuddyState, Palette, ThemeMode};

const HOST_CLASS_NAME: &str = "FreefallUiHostWindow";
const CF_UNICODETEXT_ID: u32 = 13;

// ABI from imm.h. Keep these few calls local rather than enabling the full
// Win32_UI_Input_Ime projection.
const CFS_POINT: u32 = 0x0002;
const CFS_CANDIDATEPOS: u32 = 0x0040;
const GCS_COMPSTR: u32 = 0x0008;

#[repr(C)]
struct CompositionForm {
    style: u32,
    position: POINT,
    area: RECT,
}

#[repr(C)]
struct CandidateForm {
    index: u32,
    style: u32,
    position: POINT,
    area: RECT,
}

#[link(name = "imm32")]
unsafe extern "system" {
    fn ImmGetContext(hwnd: HWND) -> *mut c_void;
    fn ImmReleaseContext(hwnd: HWND, context: *mut c_void) -> BOOL;
    fn ImmSetCompositionWindow(context: *mut c_void, form: *const CompositionForm) -> BOOL;
    fn ImmSetCandidateWindow(context: *mut c_void, form: *const CandidateForm) -> BOOL;
    fn ImmGetCompositionStringW(context: *mut c_void, index: u32, buffer: *mut c_void, bytes: u32) -> i32;
}

struct ImeContext {
    hwnd: HWND,
    raw: *mut c_void,
}

impl ImeContext {
    fn get(hwnd: HWND) -> Option<Self> {
        // SAFETY: borrow the input context on the window's thread.
        let raw = unsafe { ImmGetContext(hwnd) };
        (!raw.is_null()).then(|| Self { hwnd, raw })
    }

    fn preedit(&self) -> Option<String> {
        // SAFETY: IMM returns byte counts even for UTF-16. Query the size first,
        // then decode only the units actually copied by the second call.
        unsafe {
            let bytes = ImmGetCompositionStringW(self.raw, GCS_COMPSTR, null_mut(), 0);
            if bytes <= 0 || bytes % 2 != 0 {
                return None;
            }
            let mut units = vec![0u16; bytes as usize / 2];
            let copied = ImmGetCompositionStringW(self.raw, GCS_COMPSTR, units.as_mut_ptr().cast(), bytes as u32);
            if copied <= 0 || copied > bytes || copied % 2 != 0 {
                return None;
            }
            Some(String::from_utf16_lossy(&units[..copied as usize / 2]))
        }
    }

    fn position(&self, position: POINT) {
        let composition = CompositionForm {
            style: CFS_POINT,
            position,
            area: RECT::default(),
        };
        // Some IMEs position their first candidate list independently.
        let candidates = CandidateForm {
            index: 0,
            style: CFS_CANDIDATEPOS,
            position,
            area: RECT::default(),
        };
        // SAFETY: both forms and the borrowed input context outlive the calls.
        unsafe {
            let _ = ImmSetCompositionWindow(self.raw, &composition);
            let _ = ImmSetCandidateWindow(self.raw, &candidates);
        }
    }
}

impl Drop for ImeContext {
    fn drop(&mut self) {
        // SAFETY: release once against the same HWND used by ImmGetContext.
        unsafe {
            let _ = ImmReleaseContext(self.hwnd, self.raw);
        }
    }
}

/// Window chrome and lifecycle style.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowKind {
    /// Borderless floating transient popup (e.g. `360px` Popover Command Box):
    /// dismisses on `Esc` or deactivation (`WM_ACTIVATE(WA_INACTIVE)`).
    TransientPopup,
    /// Standard Windows utility window with immersive dark titlebar and DWM
    /// rounded corners (Onboarding `720×700`, Settings `700×520`, History
    /// `780×520`, Disclosure `480×250`).
    Utility { resizable: bool },
}

/// Configuration for creating a [`WindowHost`].
#[derive(Debug, Clone)]
pub struct WindowConfig {
    pub title: String,
    pub kind: WindowKind,
    pub width_dip: f32,
    pub height_dip: f32,
    pub initial_pos: Option<(i32, i32)>,
    pub exclude_from_capture: bool,
    pub rounded_corners: bool,
}

impl WindowConfig {
    pub fn popover(height_dip: f32, pos: Option<(i32, i32)>) -> Self {
        Self {
            title: "Freefall".to_string(),
            kind: WindowKind::TransientPopup,
            width_dip: CommandBox::WIDTH,
            height_dip,
            initial_pos: pos,
            exclude_from_capture: true,
            rounded_corners: true,
        }
    }

    pub fn disclosure() -> Self {
        Self {
            title: "What leaves your computer".to_string(),
            kind: WindowKind::Utility { resizable: false },
            width_dip: DISCLOSURE_WIDTH,
            height_dip: DISCLOSURE_HEIGHT,
            initial_pos: None,
            exclude_from_capture: true,
            rounded_corners: true,
        }
    }

    pub fn onboarding() -> Self {
        Self {
            title: "Freefall".to_string(),
            kind: WindowKind::Utility { resizable: false },
            width_dip: 720.0,
            height_dip: 700.0,
            initial_pos: None,
            exclude_from_capture: true,
            rounded_corners: true,
        }
    }

    pub fn settings() -> Self {
        Self {
            title: "Settings".to_string(),
            kind: WindowKind::Utility { resizable: false },
            width_dip: 700.0,
            height_dip: 520.0,
            initial_pos: None,
            exclude_from_capture: true,
            rounded_corners: true,
        }
    }

    pub fn history() -> Self {
        Self {
            title: "History".to_string(),
            kind: WindowKind::Utility { resizable: true },
            width_dip: 780.0,
            height_dip: 520.0,
            initial_pos: None,
            exclude_from_capture: true,
            rounded_corners: true,
        }
    }
}

/// Mouse button classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
}

/// High-level events delivered from the Win32 `WndProc` to any UI view handler.
#[derive(Debug, Clone, PartialEq)]
pub enum HostEvent {
    MouseMove(Point),
    MouseDown {
        pos: Point,
        button: MouseButton,
    },
    MouseUp {
        pos: Point,
        button: MouseButton,
    },
    /// Positive `delta_y` scrolls down (natural pixel delta in logical DIPs).
    MouseWheel {
        pos: Point,
        delta_y: f32,
    },
    KeyDown {
        vk: u16,
        ctrl: bool,
        shift: bool,
        alt: bool,
    },
    CharInput(char),
    ImeStart,
    /// Uncommitted text at the caret. Committed characters arrive via `CharInput`.
    ImeComposition(Option<String>),
    ImeEnd,
    TabFocus {
        reverse: bool,
    },
    ReturnPressed,
    Escape,
    ClipboardPaste(String),
    ClipboardCopyRequested,
    ClipboardCutRequested,
    SelectAll,
    Undo,
    Redo,
    FocusLost,
    Resized {
        width_dip: f32,
        height_dip: f32,
    },
    DpiChanged {
        scale: f32,
    },
    ThemeChanged(ThemeMode),
    CloseRequested,
}

/// Trait implemented by views hosted inside [`WindowHost`].
pub trait HostHandler {
    fn render(&mut self, theme: ThemeMode, dpi_scale: f32) -> Canvas;
    fn on_event(&mut self, event: HostEvent, host: &HostHandle);
}

struct WindowTelemetry {
    last_canvas: Mutex<Option<Canvas>>,
    paint_tracker: Mutex<LatencyTracker>,
    ime_cursor: Mutex<(f32, f32, f32)>,
}

impl WindowTelemetry {
    fn new() -> Self {
        Self {
            last_canvas: Mutex::new(None),
            paint_tracker: Mutex::new(LatencyTracker::new()),
            ime_cursor: Mutex::new((0.0, 0.0, 0.0)),
        }
    }
}

fn telemetry_registry() -> &'static Mutex<HashMap<isize, Arc<WindowTelemetry>>> {
    static REGISTRY: OnceLock<Mutex<HashMap<isize, Arc<WindowTelemetry>>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

fn register_window_telemetry(hwnd: HWND, telemetry: Arc<WindowTelemetry>) {
    let key = hwnd.0 as isize;
    if key == 0 {
        return;
    }
    if let Ok(mut map) = telemetry_registry().lock() {
        map.insert(key, telemetry);
    }
}

fn unregister_window_telemetry(hwnd_key: isize) {
    if hwnd_key == 0 {
        return;
    }
    if let Ok(mut map) = telemetry_registry().lock() {
        map.remove(&hwnd_key);
    }
}

fn lookup_window_telemetry(hwnd: HWND) -> Option<Arc<WindowTelemetry>> {
    let key = hwnd.0 as isize;
    if key == 0 {
        return None;
    }
    telemetry_registry().lock().ok()?.get(&key).cloned()
}

/// Build a crisp 32-bit ARGB Canopy Drop window `HICON` at `size_px` (`16` for
/// `ICON_SMALL`, `32` for `ICON_BIG`). Caller owns the returned `HICON` and must
/// release it with `DestroyIcon`.
pub fn build_canopy_window_hicon(size_px: u32) -> Result<HICON, String> {
    let size = size_px.clamp(16, 64);
    let mut canvas = Canvas::new(size as f32, size as f32, 1.0);
    let palette = Palette::for_mode(ThemeMode::Light);
    let pad = (size as f32 * 0.08).max(1.0);
    canvas.draw_drop_mark(pad, pad, size as f32 - pad * 2.0, &palette, BuddyState::Idle);
    let bgra = canvas.to_bgra_premultiplied();

    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size as i32,
            biHeight: -(size as i32), // top-down 32bpp BGRA DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    // SAFETY: creates temporary 32bpp color DIB + 1bpp zero mask, constructs HICON via
    // CreateIconIndirect, and immediately frees both temporary HBITMAP handles.
    unsafe {
        let mut bits: *mut c_void = null_mut();
        let color_bmp: HBITMAP = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
            .map_err(|e| format!("window icon CreateDIBSection: {e}"))?;
        if bits.is_null() {
            let _ = DeleteObject(color_bmp.into());
            return Err("window icon CreateDIBSection returned null pixel buffer".into());
        }
        std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits as *mut u8, bgra.len());

        let mask_stride = (size as usize).div_ceil(16) * 2;
        let mask_bits = vec![0u8; mask_stride * (size as usize)];
        let mask_bmp: HBITMAP = CreateBitmap(
            size as i32,
            size as i32,
            1,
            1,
            Some(mask_bits.as_ptr() as *const c_void),
        );
        if mask_bmp.is_invalid() {
            let _ = DeleteObject(color_bmp.into());
            return Err("window icon CreateBitmap failed".into());
        }

        let icon_info = ICONINFO {
            fIcon: TRUE,
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask_bmp,
            hbmColor: color_bmp,
        };
        let icon = CreateIconIndirect(&icon_info).map_err(|e| format!("window icon CreateIconIndirect: {e}"));
        let _ = DeleteObject(color_bmp.into());
        let _ = DeleteObject(mask_bmp.into());
        icon
    }
}

/// Lightweight handle passed into [`HostHandler::on_event`] so views can
/// trigger redraws, resize, copy to clipboard, capture rendered PNGs, inspect
/// paint stats, or close/hide the window.
#[derive(Debug, Clone, Copy)]
pub struct HostHandle {
    hwnd: HWND,
}

impl HostHandle {
    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// Current monitor DPI scale factor for this window (`1.0` at 96 DPI, `1.25` at 120 DPI, etc.).
    pub fn dpi_scale(&self) -> f32 {
        // SAFETY: queries Win32 per-window DPI for a valid HWND on this thread.
        let dpi = unsafe { GetDpiForWindow(self.hwnd) };
        if dpi == 0 {
            1.0
        } else {
            (dpi as f32 / 96.0).clamp(1.0, 4.0)
        }
    }

    /// Anchor the IME just below the caret. All coordinates are client DIPs.
    pub fn set_ime_cursor(&self, x_dip: f32, y_dip: f32, line_h_dip: f32) {
        if let Some(tel) = lookup_window_telemetry(self.hwnd)
            && let Ok(mut cursor) = tel.ime_cursor.lock()
        {
            *cursor = (x_dip, y_dip, line_h_dip);
        }
        self.apply_ime_cursor();
    }

    fn apply_ime_cursor(&self) {
        // IMM can synchronously send window messages: release both locks first.
        let cursor = lookup_window_telemetry(self.hwnd).and_then(|tel| tel.ime_cursor.lock().ok().map(|c| *c));
        if let Some((x, y, height)) = cursor
            && height > 0.0
            && let Some(context) = ImeContext::get(self.hwnd)
        {
            let scale = self.dpi_scale();
            context.position(POINT {
                x: (x * scale).round() as i32,
                y: ((y + height) * scale).round() as i32,
            });
        }
    }

    /// Current physical client `(width, height)` in pixels.
    pub fn client_size_px(&self) -> (i32, i32) {
        let mut rc = RECT::default();
        // SAFETY: queries Win32 client rect for a valid HWND.
        if unsafe { GetClientRect(self.hwnd, &mut rc) }.is_ok() {
            ((rc.right - rc.left).max(0), (rc.bottom - rc.top).max(0))
        } else {
            (0, 0)
        }
    }

    /// Resize the window in physical pixels while preserving its current origin and z-order.
    pub fn set_size_px(&self, width_px: i32, height_px: i32) {
        // SAFETY: valid window handle.
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                None,
                0,
                0,
                width_px,
                height_px,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }

    pub fn request_repaint(&self) {
        // SAFETY: valid window handle belonging to the current UI thread.
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    pub fn show(&self, activate: bool) {
        // SAFETY: valid window handle.
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_SHOW);
            if activate {
                let _ = SetForegroundWindow(self.hwnd);
            }
        }
    }

    pub fn hide(&self) {
        // SAFETY: valid window handle.
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    pub fn set_bounds(&self, x: i32, y: i32, width_px: i32, height_px: i32, activate: bool) {
        let mut flags = SWP_NOZORDER;
        if !activate {
            flags |= SWP_NOACTIVATE;
        }
        // SAFETY: valid window handle.
        unsafe {
            let _ = SetWindowPos(self.hwnd, None, x, y, width_px, height_px, flags);
        }
    }

    pub fn set_capture_exclusion(&self, exclude: bool) {
        set_capture_exclusion(self.hwnd, exclude);
    }

    pub fn write_clipboard(&self, text: &str) -> Result<(), String> {
        clipboard_write_text(self.hwnd, text)
    }

    pub fn read_clipboard(&self) -> Option<String> {
        clipboard_read_text(self.hwnd)
    }

    /// Return a clone of the most recently painted [`Canvas`] snapshot for this window.
    pub fn last_canvas(&self) -> Option<Canvas> {
        let tel = lookup_window_telemetry(self.hwnd)?;
        tel.last_canvas.lock().ok()?.clone()
    }

    /// Encode the most recently painted [`Canvas`] snapshot as PNG bytes.
    pub fn capture_rendered_png(&self) -> Option<Vec<u8>> {
        let tel = lookup_window_telemetry(self.hwnd)?;
        let guard = tel.last_canvas.lock().ok()?;
        guard.as_ref().map(Canvas::encode_png)
    }

    /// Snapshot of paint count and paint latency percentiles (`p50`, `p95`, `max` in us).
    pub fn paint_stats(&self) -> WindowPaintSnapshot {
        lookup_window_telemetry(self.hwnd)
            .and_then(|tel| tel.paint_tracker.lock().ok().map(|t| t.paint_snapshot()))
            .unwrap_or_default()
    }

    pub fn close(&self) {
        // SAFETY: destroys window on the owning thread.
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

/// Direct2D hardware presenter with true HiDPI alignment and automatic fallback to GDI `StretchDIBits`.
struct D2dPresenter {
    factory: Option<ID2D1Factory>,
    target: Option<ID2D1HwndRenderTarget>,
    bitmap: Option<(ID2D1Bitmap, u32, u32, u32)>,
}

impl D2dPresenter {
    fn new() -> Self {
        // SAFETY: D2D1CreateFactory initializes a single-threaded factory on the UI thread.
        let factory = unsafe { D2D1CreateFactory::<ID2D1Factory>(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).ok() };
        Self {
            factory,
            target: None,
            bitmap: None,
        }
    }

    fn present(
        &mut self,
        hwnd: HWND,
        canvas: &Canvas,
        client_w_px: u32,
        client_h_px: u32,
        window_dpi_scale: f32,
    ) -> bool {
        let Some(factory) = &self.factory else {
            return false;
        };
        let src_w = canvas.width();
        let src_h = canvas.height();
        if src_w == 0 || src_h == 0 {
            return false;
        }
        let pres = compute_hidpi_presentation(src_w, src_h, client_w_px, client_h_px, window_dpi_scale);
        if self.target.is_none() {
            self.bitmap = None;
            let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: pres.target_dpi,
                dpiY: pres.target_dpi,
                ..Default::default()
            };
            let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                hwnd,
                pixelSize: D2D_SIZE_U {
                    width: pres.target_width_px,
                    height: pres.target_height_px,
                },
                // Present immediately so WM_PAINT never blocks the UI thread on
                // monitor/virtual-display VSync (DWM still composites tear-free).
                presentOptions: D2D1_PRESENT_OPTIONS_IMMEDIATELY,
            };
            // SAFETY: hwnd is a valid window owned by this thread.
            match unsafe { factory.CreateHwndRenderTarget(&rt_props, &hwnd_props) } {
                Ok(t) => self.target = Some(t),
                Err(_) => return false,
            }
        }
        let Some(target) = &self.target else {
            return false;
        };

        // SAFETY: target matches hwnd; keep pixel size and DPI synced with physical client bounds.
        unsafe {
            let cur = target.GetPixelSize();
            if cur.width != pres.target_width_px || cur.height != pres.target_height_px {
                let size = D2D_SIZE_U {
                    width: pres.target_width_px,
                    height: pres.target_height_px,
                };
                if target.Resize(&size).is_err() {
                    self.target = None;
                    self.bitmap = None;
                    return false;
                }
            }
            target.SetDpi(pres.target_dpi, pres.target_dpi);
            let bgra = canvas.to_bgra_premultiplied();
            let bmp_dpi = 96.0 * canvas.scale();
            let dpi_bits = bmp_dpi.to_bits();
            let needs_new_bmp = match &self.bitmap {
                Some((bmp, w, h, d)) if *w == src_w && *h == src_h && *d == dpi_bits => bmp
                    .CopyFromMemory(None, bgra.as_ptr() as *const c_void, src_w * 4)
                    .is_err(),
                _ => true,
            };
            if needs_new_bmp {
                let props = D2D1_BITMAP_PROPERTIES {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: bmp_dpi,
                    dpiY: bmp_dpi,
                };
                match target.CreateBitmap(
                    D2D_SIZE_U {
                        width: src_w,
                        height: src_h,
                    },
                    Some(bgra.as_ptr() as *const c_void),
                    src_w * 4,
                    &props,
                ) {
                    Ok(b) => self.bitmap = Some((b, src_w, src_h, dpi_bits)),
                    Err(_) => {
                        self.bitmap = None;
                        return false;
                    }
                }
            }
            let Some((bitmap, _, _, _)) = &self.bitmap else {
                return false;
            };
            let dest = D2D_RECT_F {
                left: 0.0,
                top: 0.0,
                right: pres.dest_width_dip,
                bottom: pres.dest_height_dip,
            };
            let interp = if pres.needs_scaling {
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR
            } else {
                D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR
            };
            target.BeginDraw();
            target.DrawBitmap(bitmap, Some(&dest), 1.0, interp, None);
            if target.EndDraw(None, None).is_err() {
                self.target = None;
                self.bitmap = None;
                return false;
            }
        }
        true
    }
}

struct WindowBox {
    hwnd_key: isize,
    kind: WindowKind,
    rounded: bool,
    theme: ThemeMode,
    dpi_scale: f32,
    high_surrogate: Option<u16>,
    icon_small: Option<HICON>,
    icon_big: Option<HICON>,
    telemetry: Arc<WindowTelemetry>,
    d2d: D2dPresenter,
    handler: Box<dyn HostHandler>,
}

impl Drop for WindowBox {
    fn drop(&mut self) {
        unregister_window_telemetry(self.hwnd_key);
        // SAFETY: destroy our owned Canopy window HICON handles once during WM_NCDESTROY.
        unsafe {
            if let Some(icon) = self.icon_small.take()
                && !icon.is_invalid()
            {
                let _ = DestroyIcon(icon);
            }
            if let Some(icon) = self.icon_big.take()
                && !icon.is_invalid()
            {
                let _ = DestroyIcon(icon);
            }
        }
    }
}

/// Owned native Win32 window hosting a [`HostHandler`] implementation.
pub struct WindowHost {
    hwnd: HWND,
}

impl WindowHost {
    /// Create a native Win32 window hosting `handler` with Windows 11 DWM
    /// rounded corners and immersive dark titlebar sync.
    pub fn create(config: WindowConfig, handler: Box<dyn HostHandler>) -> Result<Self, String> {
        register_host_class()?;
        let theme = read_system_theme();
        let (style, ex_style) = match config.kind {
            WindowKind::TransientPopup => (WS_POPUP | WS_CLIPCHILDREN, WS_EX_TOPMOST | WS_EX_TOOLWINDOW),
            WindowKind::Utility { resizable } => {
                let s = if resizable {
                    WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN
                } else {
                    (WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN) & !WS_THICKFRAME & !WS_MAXIMIZEBOX
                };
                (s, WINDOW_EX_STYLE(0))
            }
        };

        let title_w = HSTRING::from(config.title.as_str());
        let class_w = HSTRING::from(HOST_CLASS_NAME);
        let init_dpi = 96u32;
        let (outer_w, outer_h) = adjust_outer_size(config.width_dip, config.height_dip, style, ex_style, init_dpi);
        let (x, y) = config.initial_pos.unwrap_or((100, 100));

        let telemetry = Arc::new(WindowTelemetry::new());
        let state = Box::new(WindowBox {
            hwnd_key: 0,
            kind: config.kind,
            rounded: config.rounded_corners,
            theme,
            dpi_scale: 1.0,
            high_surrogate: None,
            icon_small: None,
            icon_big: None,
            telemetry: Arc::clone(&telemetry),
            d2d: D2dPresenter::new(),
            handler,
        });
        let raw_state = Box::into_raw(state);

        // SAFETY: class is registered; `raw_state` is installed into GWLP_USERDATA
        // in WM_NCCREATE and reclaimed in WM_NCDESTROY (or on creation failure below).
        let hwnd = unsafe {
            let hinst = GetModuleHandleW(None).map_err(|e| format!("GetModuleHandleW: {e}"))?;
            CreateWindowExW(
                ex_style,
                PCWSTR(class_w.as_ptr()),
                PCWSTR(title_w.as_ptr()),
                style,
                x,
                y,
                outer_w,
                outer_h,
                None,
                None,
                Some(hinst.into()),
                Some(raw_state as *const c_void),
            )
        };
        let hwnd = match hwnd {
            Ok(h) => h,
            Err(e) => {
                // SAFETY: WM_NCDESTROY never ran because CreateWindowExW failed.
                unsafe {
                    drop(Box::from_raw(raw_state));
                }
                return Err(format!("CreateWindowExW: {e}"));
            }
        };

        register_window_telemetry(hwnd, telemetry);
        // SAFETY: valid HWND with live WindowBox installed during WM_NCCREATE.
        unsafe {
            let ptr = GetWindowLongPtrW_checked(hwnd);
            if !ptr.is_null() {
                (*ptr).hwnd_key = hwnd.0 as isize;
            }
        }

        // Attach dynamically built Canopy Drop HICONs (16px small + 32px big) on Utility windows.
        if matches!(config.kind, WindowKind::Utility { .. }) {
            let icon_small = build_canopy_window_hicon(16).ok();
            let icon_big = build_canopy_window_hicon(32).ok();
            // SAFETY: attaches owned HICONs to our own Utility HWND; freed in WindowBox::drop on WM_NCDESTROY.
            unsafe {
                let ptr = GetWindowLongPtrW_checked(hwnd);
                if !ptr.is_null() {
                    (*ptr).icon_small = icon_small;
                    (*ptr).icon_big = icon_big;
                }
                if let Some(ic) = icon_small {
                    let _ = SendMessageW(
                        hwnd,
                        WM_SETICON,
                        Some(WPARAM(ICON_SMALL as usize)),
                        Some(LPARAM(ic.0 as isize)),
                    );
                }
                if let Some(ic) = icon_big {
                    let _ = SendMessageW(
                        hwnd,
                        WM_SETICON,
                        Some(WPARAM(ICON_BIG as usize)),
                        Some(LPARAM(ic.0 as isize)),
                    );
                }
            }
        }

        // Sync actual monitor DPI now that we have an HWND.
        // SAFETY: valid HWND.
        let actual_dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
        let actual_scale = actual_dpi as f32 / 96.0;
        if actual_dpi != init_dpi {
            let (aw, ah) = adjust_outer_size(config.width_dip, config.height_dip, style, ex_style, actual_dpi);
            // SAFETY: valid HWND and stored WindowBox pointer.
            unsafe {
                let ptr = GetWindowLongPtrW_checked(hwnd);
                if !ptr.is_null() {
                    (*ptr).dpi_scale = actual_scale;
                }
                let _ = SetWindowPos(hwnd, None, 0, 0, aw, ah, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
            }
        }

        apply_dwm_styling(hwnd, theme == ThemeMode::Dark, config.rounded_corners);
        set_capture_exclusion(hwnd, config.exclude_from_capture);

        Ok(Self { hwnd })
    }

    pub fn handle(&self) -> HostHandle {
        HostHandle { hwnd: self.hwnd }
    }

    pub fn capture_rendered_png(&self) -> Option<Vec<u8>> {
        self.handle().capture_rendered_png()
    }

    pub fn paint_stats(&self) -> WindowPaintSnapshot {
        self.handle().paint_stats()
    }

    /// Run a standard Win32 message loop until `WM_QUIT` (or error).
    pub fn run_message_loop() {
        let mut msg = MSG::default();
        // SAFETY: standard Win32 message pump on the UI thread; stops on 0 (WM_QUIT) or -1 (error).
        unsafe {
            while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    pub fn post_quit(code: i32) {
        // SAFETY: posts WM_QUIT to current thread's message queue.
        unsafe {
            PostQuitMessage(code);
        }
    }
}

impl Drop for WindowHost {
    fn drop(&mut self) {
        // SAFETY: destroys HWND only if still a live window; WM_NCDESTROY frees WindowBox.
        unsafe {
            if !self.hwnd.0.is_null() && IsWindow(Some(self.hwnd)).as_bool() {
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

/// Apply Windows 11 DWM rounded corners and immersive dark titlebar attributes.
pub fn apply_dwm_styling(hwnd: HWND, dark: bool, rounded: bool) {
    let dark_val: BOOL = BOOL::from(dark);
    let corner: DWM_WINDOW_CORNER_PREFERENCE = if rounded { DWMWCP_ROUND } else { DWMWCP_DONOTROUND };
    // SAFETY: valid attribute sizes matching Win32 DWM documentation; failures on
    // older Windows 10 builds are safely ignored.
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark_val as *const BOOL as *const c_void,
            size_of::<BOOL>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const DWM_WINDOW_CORNER_PREFERENCE as *const c_void,
            size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
        );
    }
}

/// Set `WDA_EXCLUDEFROMCAPTURE` vs `WDA_NONE` on a Freefall UI window.
pub fn set_capture_exclusion(hwnd: HWND, exclude: bool) {
    let affinity = if exclude { WDA_EXCLUDEFROMCAPTURE } else { WDA_NONE };
    // SAFETY: valid HWND.
    unsafe {
        let _ = SetWindowDisplayAffinity(hwnd, affinity);
    }
}

/// Read the active Windows app theme (`Light` / `Dark`) from
/// `HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize\AppsUseLightTheme`.
pub fn read_system_theme() -> ThemeMode {
    match read_personalize_dword("AppsUseLightTheme") {
        Some(0) => ThemeMode::Dark,
        _ => ThemeMode::Light,
    }
}

/// True when the Windows shell/taskbar uses dark mode (`SystemUsesLightTheme == 0`,
/// falling back to `AppsUseLightTheme == 0`).
pub fn read_taskbar_dark() -> bool {
    match read_personalize_dword("SystemUsesLightTheme") {
        Some(0) => true,
        Some(_) => false,
        None => read_system_theme() == ThemeMode::Dark,
    }
}

/// Read live Windows accessibility & transparency settings (`Theme.Accessibility`).
pub fn read_accessibility() -> Accessibility {
    let mut a11y = Accessibility::from_env();
    if read_personalize_dword("EnableTransparency") == Some(0) {
        a11y.reduce_transparency = true;
    }
    // SAFETY: querying read-only system accessibility parameters.
    unsafe {
        let mut anim = TRUE;
        if SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some(&mut anim as *mut BOOL as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
            && !anim.as_bool()
        {
            a11y.reduce_motion = true;
        }
        let mut hc = HIGHCONTRASTW {
            cbSize: size_of::<HIGHCONTRASTW>() as u32,
            ..Default::default()
        };
        if SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            hc.cbSize,
            Some(&mut hc as *mut HIGHCONTRASTW as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
            && (hc.dwFlags & HCF_HIGHCONTRASTON).0 != 0
        {
            a11y.increase_contrast = true;
        }
    }
    a11y
}

fn read_personalize_dword(value_name: &str) -> Option<u32> {
    let subkey = HSTRING::from("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
    let value = HSTRING::from(value_name);
    let mut data = 0u32;
    let mut size = size_of::<u32>() as u32;
    // SAFETY: reads a 4-byte REG_DWORD from HKCU into `data`.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            PCWSTR(value.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut data as *mut u32 as *mut c_void),
            Some(&mut size),
        )
    };
    if status.is_ok() { Some(data) } else { None }
}

/// Enumerate all active Windows monitors as `(monitor_bounds, work_area)` pairs
/// in physical screen coordinates for [`CommandBox`] placement.
pub fn monitor_work_areas() -> Vec<(Rect, Rect)> {
    unsafe extern "system" fn enum_cb(hmon: HMONITOR, _hdc: HDC, _rect: *mut RECT, data: LPARAM) -> BOOL {
        let out = unsafe { &mut *(data.0 as *mut Vec<(Rect, Rect)>) };
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if unsafe { GetMonitorInfoW(hmon, &mut info).as_bool() } {
            let bounds = rect_from_win32(info.rcMonitor);
            let work = rect_from_win32(info.rcWork);
            out.push((bounds, work));
        }
        TRUE
    }

    let mut monitors: Vec<(Rect, Rect)> = Vec::new();
    // SAFETY: callback borrows `monitors` synchronously until EnumDisplayMonitors returns.
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(enum_cb), LPARAM(&mut monitors as *mut _ as isize));
    }
    monitors
}

pub fn rect_from_win32(r: RECT) -> Rect {
    Rect::new(
        r.left as f32,
        r.top as f32,
        (r.right - r.left) as f32,
        (r.bottom - r.top) as f32,
    )
}

/// Read UTF-8 text from the Windows clipboard (`CF_UNICODETEXT`).
pub fn clipboard_read_text(hwnd: HWND) -> Option<String> {
    // SAFETY: balanced OpenClipboard / GlobalLock / GlobalUnlock / CloseClipboard.
    unsafe {
        if OpenClipboard(Some(hwnd)).is_err() {
            return None;
        }
        let result = (|| {
            let handle = GetClipboardData(CF_UNICODETEXT_ID).ok()?;
            let ptr = GlobalLock(windows::Win32::Foundation::HGLOBAL(handle.0)) as *const u16;
            if ptr.is_null() {
                return None;
            }
            let mut len = 0usize;
            while *ptr.add(len) != 0 && len < 65_536 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(ptr, len);
            let text = String::from_utf16_lossy(slice);
            let _ = GlobalUnlock(windows::Win32::Foundation::HGLOBAL(handle.0));
            Some(text)
        })();
        let _ = CloseClipboard();
        result
    }
}

/// Write UTF-8 text to the Windows clipboard (`CF_UNICODETEXT`).
pub fn clipboard_write_text(hwnd: HWND, text: &str) -> Result<(), String> {
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    wide.push(0);
    let bytes = wide.len() * size_of::<u16>();

    // SAFETY: allocates GMEM_MOVEABLE buffer, populates UTF-16LE NUL-terminated text,
    // and transfers ownership to the clipboard via SetClipboardData.
    unsafe {
        OpenClipboard(Some(hwnd)).map_err(|e| format!("OpenClipboard: {e}"))?;
        let res = (|| -> Result<(), String> {
            EmptyClipboard().map_err(|e| format!("EmptyClipboard: {e}"))?;
            let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes).map_err(|e| format!("GlobalAlloc: {e}"))?;
            let dst = GlobalLock(hmem) as *mut u16;
            if dst.is_null() {
                let _ = GlobalFree(Some(hmem));
                return Err("GlobalLock returned null".into());
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
            let _ = GlobalUnlock(hmem);
            if let Err(e) = SetClipboardData(CF_UNICODETEXT_ID, Some(windows::Win32::Foundation::HANDLE(hmem.0))) {
                let _ = GlobalFree(Some(hmem));
                return Err(format!("SetClipboardData: {e}"));
            }
            Ok(())
        })();
        let _ = CloseClipboard();
        res
    }
}

/// Blit an RGBA8 [`Canvas`] onto a Win32 `HDC` via top-down 32bpp `StretchDIBits`,
/// enabling `HALFTONE` filtering whenever HiDPI scaling is active.
pub fn blit_canvas_gdi(hdc: HDC, canvas: &Canvas, dest_w: i32, dest_h: i32) {
    if dest_w <= 0 || dest_h <= 0 || canvas.width() == 0 || canvas.height() == 0 {
        return;
    }
    let bgra = canvas.to_bgra_premultiplied();
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: canvas.width() as i32,
            biHeight: -(canvas.height() as i32), // top-down DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    // SAFETY: `bgra` length equals `width * height * 4` bytes matching `bmi`.
    unsafe {
        if canvas.width() as i32 != dest_w || canvas.height() as i32 != dest_h {
            let _ = SetStretchBltMode(hdc, HALFTONE);
            let _ = SetBrushOrgEx(hdc, 0, 0, None);
        }
        StretchDIBits(
            hdc,
            0,
            0,
            dest_w,
            dest_h,
            0,
            0,
            canvas.width() as i32,
            canvas.height() as i32,
            Some(bgra.as_ptr() as *const c_void),
            &bmi,
            DIB_RGB_COLORS,
            SRCCOPY,
        );
    }
}

fn adjust_outer_size(
    width_dip: f32,
    height_dip: f32,
    style: WINDOW_STYLE,
    ex: WINDOW_EX_STYLE,
    dpi: u32,
) -> (i32, i32) {
    let scale = dpi as f32 / 96.0;
    let mut rc = RECT {
        left: 0,
        top: 0,
        right: (width_dip * scale).round() as i32,
        bottom: (height_dip * scale).round() as i32,
    };
    // SAFETY: computes window rect including non-client borders for the given DPI.
    unsafe {
        let _ = AdjustWindowRectExForDpi(&mut rc, style, false, ex, dpi);
    }
    (rc.right - rc.left, rc.bottom - rc.top)
}

fn register_host_class() -> Result<(), String> {
    static ONCE: std::sync::OnceLock<Result<(), String>> = std::sync::OnceLock::new();
    ONCE.get_or_init(|| {
        let class_w = HSTRING::from(HOST_CLASS_NAME);
        // SAFETY: registers the process-global Win32 window class once.
        unsafe {
            let hinst = GetModuleHandleW(None).map_err(|e| format!("GetModuleHandleW: {e}"))?;
            let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
                lpfnWndProc: Some(host_wnd_proc),
                hInstance: hinst.into(),
                hCursor: cursor,
                lpszClassName: PCWSTR(class_w.as_ptr()),
                ..Default::default()
            };
            if RegisterClassExW(&wc) == 0 {
                return Err("RegisterClassExW failed for FreefallUiHostWindow".into());
            }
        }
        Ok(())
    })
    .clone()
}

#[allow(non_snake_case)]
unsafe fn GetWindowLongPtrW_checked(hwnd: HWND) -> *mut WindowBox {
    // SAFETY: reads GWLP_USERDATA installed during WM_NCCREATE.
    unsafe { windows::Win32::UI::WindowsAndMessaging::GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowBox }
}

fn lparam_point_dip(lparam: LPARAM, scale: f32) -> Point {
    let x = (lparam.0 & 0xFFFF) as i16 as f32;
    let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
    Point::new(x / scale, y / scale)
}

fn key_down(vk: u16) -> bool {
    // SAFETY: queries async/sync modifier key state on the UI thread.
    unsafe { GetKeyState(vk as i32) < 0 }
}

unsafe extern "system" fn host_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        // SAFETY: lparam points to CREATESTRUCTW containing our Box<WindowBox> pointer.
        unsafe {
            let cs = &*(lparam.0 as *const windows::Win32::UI::WindowsAndMessaging::CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        }
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }

    let state_ptr = unsafe { GetWindowLongPtrW_checked(hwnd) };
    if state_ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }

    if msg == WM_NCDESTROY {
        // SAFETY: final message for this HWND; reclaim WindowBox cleanly.
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(state_ptr));
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
    }

    let state = unsafe { &mut *state_ptr };
    let handle = HostHandle { hwnd };

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let t0 = Instant::now();
            let mut ps = PAINTSTRUCT::default();
            // SAFETY: balanced BeginPaint / EndPaint.
            unsafe {
                let hdc = BeginPaint(hwnd, &mut ps);
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                let client_w = (rc.right - rc.left).max(0);
                let client_h = (rc.bottom - rc.top).max(0);
                let canvas = state.handler.render(state.theme, state.dpi_scale);
                if !state
                    .d2d
                    .present(hwnd, &canvas, client_w as u32, client_h as u32, state.dpi_scale)
                {
                    blit_canvas_gdi(hdc, &canvas, client_w, client_h);
                }
                if let Ok(mut slot) = state.telemetry.last_canvas.lock() {
                    *slot = Some(canvas);
                }
                let _ = EndPaint(hwnd, &ps);
            }
            let dur_us = t0.elapsed().as_micros().min(u64::MAX as u128) as u64;
            if let Ok(mut tracker) = state.telemetry.paint_tracker.lock() {
                tracker.record_rendered(dur_us);
            }
            LRESULT(0)
        }
        WM_PRINTCLIENT => {
            let target_hdc = HDC(wparam.0 as *mut c_void);
            if !target_hdc.is_invalid() {
                let mut rc = RECT::default();
                // SAFETY: queries client area of this live HWND for PrintWindow rendering.
                unsafe {
                    let _ = GetClientRect(hwnd, &mut rc);
                }
                let client_w = (rc.right - rc.left).max(1);
                let client_h = (rc.bottom - rc.top).max(1);
                let canvas = state
                    .telemetry
                    .last_canvas
                    .lock()
                    .ok()
                    .and_then(|g| g.clone())
                    .unwrap_or_else(|| {
                        let rendered = state.handler.render(state.theme, state.dpi_scale);
                        if let Ok(mut slot) = state.telemetry.last_canvas.lock() {
                            *slot = Some(rendered.clone());
                        }
                        rendered
                    });
                blit_canvas_gdi(target_hdc, &canvas, client_w, client_h);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let pt = lparam_point_dip(lparam, state.dpi_scale);
            state.handler.on_event(HostEvent::MouseMove(pt), &handle);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let pt = lparam_point_dip(lparam, state.dpi_scale);
            state.handler.on_event(
                HostEvent::MouseDown {
                    pos: pt,
                    button: MouseButton::Left,
                },
                &handle,
            );
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let pt = lparam_point_dip(lparam, state.dpi_scale);
            state.handler.on_event(
                HostEvent::MouseUp {
                    pos: pt,
                    button: MouseButton::Left,
                },
                &handle,
            );
            LRESULT(0)
        }
        WM_RBUTTONDOWN => {
            let pt = lparam_point_dip(lparam, state.dpi_scale);
            state.handler.on_event(
                HostEvent::MouseDown {
                    pos: pt,
                    button: MouseButton::Right,
                },
                &handle,
            );
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let pt = lparam_point_dip(lparam, state.dpi_scale);
            state.handler.on_event(
                HostEvent::MouseUp {
                    pos: pt,
                    button: MouseButton::Right,
                },
                &handle,
            );
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let wheel_delta = ((wparam.0 >> 16) & 0xFFFF) as i16 as f32;
            // Positive wheel_delta = scroll up -> negative scroll offset delta.
            let delta_y = -(wheel_delta / 120.0) * 36.0;
            // WM_MOUSEWHEEL delivers screen coordinates; convert to client DIPs.
            let mut scr = POINT {
                x: (lparam.0 & 0xFFFF) as i16 as i32,
                y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
            };
            // SAFETY: converts screen point to client coordinates for this live HWND.
            unsafe {
                let _ = ScreenToClient(hwnd, &mut scr);
            }
            let pt = Point::new(scr.x as f32 / state.dpi_scale, scr.y as f32 / state.dpi_scale);
            state
                .handler
                .on_event(HostEvent::MouseWheel { pos: pt, delta_y }, &handle);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = (wparam.0 & 0xFFFF) as u16;
            let ctrl = key_down(VK_CONTROL.0);
            let shift = key_down(VK_SHIFT.0);
            let alt = key_down(VK_MENU.0);

            if vk == VK_ESCAPE.0 {
                state.handler.on_event(HostEvent::Escape, &handle);
                return LRESULT(0);
            }
            if vk == VK_TAB.0 && !ctrl && !alt {
                state.handler.on_event(HostEvent::TabFocus { reverse: shift }, &handle);
                return LRESULT(0);
            }
            if vk == VK_RETURN.0 && !ctrl && !alt {
                state.handler.on_event(HostEvent::ReturnPressed, &handle);
                return LRESULT(0);
            }
            if ctrl && !alt {
                match vk {
                    0x56 => {
                        // Ctrl+V
                        if let Some(clip) = clipboard_read_text(hwnd) {
                            state.handler.on_event(HostEvent::ClipboardPaste(clip), &handle);
                        }
                        return LRESULT(0);
                    }
                    0x43 => {
                        // Ctrl+C
                        state.handler.on_event(HostEvent::ClipboardCopyRequested, &handle);
                        return LRESULT(0);
                    }
                    0x58 => {
                        // Ctrl+X
                        state.handler.on_event(HostEvent::ClipboardCutRequested, &handle);
                        return LRESULT(0);
                    }
                    0x41 => {
                        // Ctrl+A
                        state.handler.on_event(HostEvent::SelectAll, &handle);
                        return LRESULT(0);
                    }
                    0x5A => {
                        // Ctrl+Z / Ctrl+Shift+Z
                        let ev = if shift { HostEvent::Redo } else { HostEvent::Undo };
                        state.handler.on_event(ev, &handle);
                        return LRESULT(0);
                    }
                    0x59 => {
                        // Ctrl+Y
                        state.handler.on_event(HostEvent::Redo, &handle);
                        return LRESULT(0);
                    }
                    _ => {}
                }
            }
            state
                .handler
                .on_event(HostEvent::KeyDown { vk, ctrl, shift, alt }, &handle);
            LRESULT(0)
        }
        WM_CHAR => {
            let unit = (wparam.0 & 0xFFFF) as u16;
            if (0xD800..=0xDBFF).contains(&unit) {
                state.high_surrogate = Some(unit);
            } else if (0xDC00..=0xDFFF).contains(&unit) {
                if let Some(hi) = state.high_surrogate.take() {
                    let pair = [hi, unit];
                    if let Some(Ok(ch)) = char::decode_utf16(pair).next() {
                        state.handler.on_event(HostEvent::CharInput(ch), &handle);
                    }
                }
            } else {
                state.high_surrogate = None;
                if let Some(ch) = char::from_u32(unit as u32)
                    && !ch.is_control()
                {
                    state.handler.on_event(HostEvent::CharInput(ch), &handle);
                }
            }
            LRESULT(0)
        }
        WM_IME_STARTCOMPOSITION => {
            state.handler.on_event(HostEvent::ImeStart, &handle);
            handle.apply_ime_cursor();
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_IME_COMPOSITION => {
            if lparam.0 as u32 & GCS_COMPSTR != 0 {
                let preedit = ImeContext::get(hwnd).and_then(|context| context.preedit());
                state.handler.on_event(HostEvent::ImeComposition(preedit), &handle);
            }
            // Leave result strings to the default IME window and WM_CHAR.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_IME_ENDCOMPOSITION => {
            state.handler.on_event(HostEvent::ImeComposition(None), &handle);
            // A handler can close the window synchronously.
            if unsafe { GetWindowLongPtrW_checked(hwnd) } == state_ptr {
                state.handler.on_event(HostEvent::ImeEnd, &handle);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_ACTIVATE => {
            let active = (wparam.0 & 0xFFFF) as u32;
            if active == WA_INACTIVE && state.kind == WindowKind::TransientPopup {
                state.handler.on_event(HostEvent::FocusLost, &handle);
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_SIZE => {
            let w_px = (lparam.0 & 0xFFFF) as u16 as f32;
            let h_px = ((lparam.0 >> 16) & 0xFFFF) as u16 as f32;
            state.handler.on_event(
                HostEvent::Resized {
                    width_dip: w_px / state.dpi_scale,
                    height_dip: h_px / state.dpi_scale,
                },
                &handle,
            );
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let new_dpi = (wparam.0 & 0xFFFF) as u32;
            let old_scale = state.dpi_scale.max(0.5);
            let scale = (new_dpi.max(96) as f32) / 96.0;
            state.dpi_scale = scale;
            // SAFETY: when Windows sends WM_DPICHANGED in-process, lparam points to a suggested RECT;
            // when lparam is null (e.g. programmatic/cross-process DPI notification), scale current bounds safely.
            unsafe {
                if lparam.0 != 0 {
                    let suggested = &*(lparam.0 as *const RECT);
                    let w = suggested.right - suggested.left;
                    let h = suggested.bottom - suggested.top;
                    if w > 0 && h > 0 {
                        let _ = SetWindowPos(
                            hwnd,
                            None,
                            suggested.left,
                            suggested.top,
                            w,
                            h,
                            SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                } else {
                    let mut rc = RECT::default();
                    if windows::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd, &mut rc).is_ok() {
                        let ratio = scale / old_scale;
                        let new_w = (((rc.right - rc.left) as f32) * ratio).round().max(120.0) as i32;
                        let new_h = (((rc.bottom - rc.top) as f32) * ratio).round().max(120.0) as i32;
                        let _ = SetWindowPos(hwnd, None, rc.left, rc.top, new_w, new_h, SWP_NOZORDER | SWP_NOACTIVATE);
                    }
                }
            }
            state.handler.on_event(HostEvent::DpiChanged { scale }, &handle);
            handle.apply_ime_cursor();
            handle.request_repaint();
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            let new_theme = read_system_theme();
            if new_theme != state.theme {
                state.theme = new_theme;
                apply_dwm_styling(hwnd, new_theme == ThemeMode::Dark, state.rounded);
                state.handler.on_event(HostEvent::ThemeChanged(new_theme), &handle);
                handle.request_repaint();
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            state.handler.on_event(HostEvent::CloseRequested, &handle);
            LRESULT(0)
        }
        WM_DESTROY => LRESULT(0),
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
