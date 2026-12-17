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

use std::ffi::c_void;
use std::mem::size_of;

use windows::Win32::Foundation::{GlobalFree, HWND, LPARAM, LRESULT, POINT, RECT, TRUE, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D_RECT_F, D2D_SIZE_U, D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1_BITMAP_PROPERTIES, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_HWND_RENDER_TARGET_PROPERTIES,
    D2D1_PRESENT_OPTIONS_NONE, D2D1_RENDER_TARGET_PROPERTIES, D2D1CreateFactory, ID2D1Factory, ID2D1HwndRenderTarget,
};
use windows::Win32::Graphics::Dwm::{
    DWM_WINDOW_CORNER_PREFERENCE, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND,
    DWMWCP_ROUND, DwmSetWindowAttribute,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, DIB_RGB_COLORS, EndPaint, EnumDisplayMonitors, GetMonitorInfoW,
    HDC, HMONITOR, InvalidateRect, MONITORINFO, PAINTSTRUCT, SRCCOPY, ScreenToClient, StretchDIBits,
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
    CS_DBLCLKS, CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GWLP_USERDATA, GetClientRect, GetMessageW, IDC_ARROW, IsWindow, LoadCursorW, MSG, PostQuitMessage,
    RegisterClassExW, SPI_GETCLIENTAREAANIMATION, SPI_GETHIGHCONTRAST, SW_HIDE, SW_SHOW, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOZORDER, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SetForegroundWindow, SetWindowDisplayAffinity,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, SystemParametersInfoW, TranslateMessage, WA_INACTIVE,
    WDA_EXCLUDEFROMCAPTURE, WDA_NONE, WINDOW_EX_STYLE, WINDOW_STYLE, WM_ACTIVATE, WM_CHAR, WM_CLOSE, WM_DESTROY,
    WM_DPICHANGED, WM_ERASEBKGND, WM_IME_ENDCOMPOSITION, WM_IME_STARTCOMPOSITION, WM_KEYDOWN, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCREATE, WM_NCDESTROY, WM_PAINT, WM_RBUTTONDOWN, WM_RBUTTONUP,
    WM_SETTINGCHANGE, WM_SIZE, WNDCLASSEXW, WS_CAPTION, WS_CLIPCHILDREN, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_OVERLAPPEDWINDOW, WS_POPUP, WS_SYSMENU, WS_THICKFRAME,
};
use windows::core::{BOOL, HSTRING, PCWSTR};

use crate::ui::canvas::{Canvas, Point, Rect};
use crate::ui::disclosure::{DISCLOSURE_HEIGHT, DISCLOSURE_WIDTH};
use crate::ui::popover::CommandBox;
use crate::ui::theme::{Accessibility, ThemeMode};

const HOST_CLASS_NAME: &str = "FreefallUiHostWindow";
const CF_UNICODETEXT_ID: u32 = 13;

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

/// Lightweight handle passed into [`HostHandler::on_event`] so views can
/// trigger redraws, resize, copy to clipboard, or close/hide the window.
#[derive(Debug, Clone, Copy)]
pub struct HostHandle {
    hwnd: HWND,
}

impl HostHandle {
    pub fn hwnd(&self) -> HWND {
        self.hwnd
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

    pub fn close(&self) {
        // SAFETY: destroys window on the owning thread.
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

/// Direct2D hardware presenter with automatic fallback to GDI `StretchDIBits`.
struct D2dPresenter {
    factory: Option<ID2D1Factory>,
    target: Option<ID2D1HwndRenderTarget>,
}

impl D2dPresenter {
    fn new() -> Self {
        // SAFETY: D2D1CreateFactory initializes a single-threaded factory on the UI thread.
        let factory = unsafe { D2D1CreateFactory::<ID2D1Factory>(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).ok() };
        Self { factory, target: None }
    }

    fn present(&mut self, hwnd: HWND, canvas: &Canvas) -> bool {
        let Some(factory) = &self.factory else {
            return false;
        };
        let w = canvas.width();
        let h = canvas.height();
        if w == 0 || h == 0 {
            return false;
        }
        let dpi = 96.0 * canvas.scale();
        let target = match &self.target {
            Some(t) => t,
            None => {
                let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: dpi,
                    dpiY: dpi,
                    ..Default::default()
                };
                let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                    hwnd,
                    pixelSize: D2D_SIZE_U { width: w, height: h },
                    presentOptions: D2D1_PRESENT_OPTIONS_NONE,
                };
                // SAFETY: hwnd is a valid window owned by this thread.
                match unsafe { factory.CreateHwndRenderTarget(&rt_props, &hwnd_props) } {
                    Ok(t) => self.target.insert(t),
                    Err(_) => return false,
                }
            }
        };

        // SAFETY: target matches hwnd; keep pixel size and DPI synced across monitor moves.
        unsafe {
            let cur = target.GetPixelSize();
            if cur.width != w || cur.height != h {
                let size = D2D_SIZE_U { width: w, height: h };
                if target.Resize(&size).is_err() {
                    self.target = None;
                    return false;
                }
            }
            target.SetDpi(dpi, dpi);
            let bgra = canvas.to_bgra_premultiplied();
            let props = D2D1_BITMAP_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: dpi,
                dpiY: dpi,
            };
            let bitmap = match target.CreateBitmap(
                D2D_SIZE_U { width: w, height: h },
                Some(bgra.as_ptr() as *const c_void),
                w * 4,
                &props,
            ) {
                Ok(b) => b,
                Err(_) => return false,
            };
            let dest = D2D_RECT_F {
                left: 0.0,
                top: 0.0,
                right: w as f32 / canvas.scale(),
                bottom: h as f32 / canvas.scale(),
            };
            target.BeginDraw();
            target.DrawBitmap(&bitmap, Some(&dest), 1.0, Default::default(), None);
            if target.EndDraw(None, None).is_err() {
                self.target = None;
                return false;
            }
        }
        true
    }
}

struct WindowBox {
    kind: WindowKind,
    rounded: bool,
    theme: ThemeMode,
    dpi_scale: f32,
    high_surrogate: Option<u16>,
    d2d: D2dPresenter,
    handler: Box<dyn HostHandler>,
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

        let state = Box::new(WindowBox {
            kind: config.kind,
            rounded: config.rounded_corners,
            theme,
            dpi_scale: 1.0,
            high_surrogate: None,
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

/// Blit an RGBA8 [`Canvas`] onto a Win32 `HDC` via top-down 32bpp `StretchDIBits`.
pub fn blit_canvas_gdi(hdc: HDC, canvas: &Canvas, dest_w: i32, dest_h: i32) {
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
            let mut ps = PAINTSTRUCT::default();
            // SAFETY: balanced BeginPaint / EndPaint.
            unsafe {
                let hdc = BeginPaint(hwnd, &mut ps);
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                let canvas = state.handler.render(state.theme, state.dpi_scale);
                if !state.d2d.present(hwnd, &canvas) {
                    blit_canvas_gdi(hdc, &canvas, rc.right - rc.left, rc.bottom - rc.top);
                }
                let _ = EndPaint(hwnd, &ps);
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
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_IME_ENDCOMPOSITION => {
            state.handler.on_event(HostEvent::ImeEnd, &handle);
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
            let scale = (new_dpi.max(96) as f32) / 96.0;
            state.dpi_scale = scale;
            // SAFETY: lparam points to suggested RECT for the new monitor DPI.
            unsafe {
                let suggested = &*(lparam.0 as *const RECT);
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    suggested.left,
                    suggested.top,
                    suggested.right - suggested.left,
                    suggested.bottom - suggested.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
            state.handler.on_event(HostEvent::DpiChanged { scale }, &handle);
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
