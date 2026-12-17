//! Native Windows System Tray icon (`Shell_NotifyIconW`), dynamic Canopy
//! status HICONs, native context menu, and single-instance named mutex +
//! reopen notification.
//!
//! 1:1 parity with macOS `StatusIcon` + `AppDelegate.statusMenu` +
//! `applicationShouldHandleReopen` in `app/Sources/FreefallApp/main.swift`.

use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;

use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, TRUE, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS, DeleteObject, HBITMAP,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION, NIN_SELECT,
    NOTIFYICON_VERSION_4, NOTIFYICONDATAW, NOTIFYICONIDENTIFIER, Shell_NotifyIconGetRect, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu,
    DestroyWindow, FindWindowW, GWLP_USERDATA, GetCursorPos, GetWindowLongPtrW, HICON, ICONINFO, IsWindow, MF_CHECKED,
    MF_GRAYED, MF_POPUP, MF_SEPARATOR, MF_STRING, PostMessageW, RegisterClassExW, RegisterWindowMessageW,
    SetForegroundWindow, SetWindowLongPtrW, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    TrackPopupMenuEx, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CONTEXTMENU, WM_LBUTTONUP, WM_NCCREATE, WM_NCDESTROY,
    WM_NULL, WM_RBUTTONUP, WM_SETTINGCHANGE, WNDCLASSEXW,
};
use windows::core::{HSTRING, PCWSTR};

use crate::ui::canvas::Rect;
use crate::ui::popover::{InputMode, TrayStatus, render_tray_icon_canvas};
use crate::win::window_host::{read_taskbar_dark, rect_from_win32};

const TRAY_WINDOW_CLASS: &str = "FreefallTrayHostWindow";
const SINGLE_INSTANCE_MUTEX: &str = "Local\\FreefallDesktopSingleInstance";
const REOPEN_MESSAGE_NAME: &str = "FreefallReopenCommandBox";
const TASKBAR_CREATED_NAME: &str = "TaskbarCreated";

const WM_TRAY_CALLBACK: u32 = WM_APP + 101;
const TRAY_ICON_UID: u32 = 1;
/// `NIN_KEYSELECT = NIN_SELECT | NINF_KEY` (`WM_USER + 1`).
const NIN_KEYSELECT_MSG: u32 = NIN_SELECT | 1;

const ID_OPEN_FREEFALL: u32 = 1001;
const ID_MODE_DRY_RUN: u32 = 1010;
const ID_MODE_BACKGROUND: u32 = 1011;
const ID_MODE_DRIVE: u32 = 1012;
const ID_MODE_GUIDE: u32 = 1013;
const ID_CHECK_UPDATES: u32 = 1020;
const ID_ROLLBACK: u32 = 1021;
const ID_SETTINGS: u32 = 1030;
const ID_HISTORY: u32 = 1031;
const ID_QUIT: u32 = 1099;

/// Single-instance named mutex guard; keeps ownership for the process lifetime.
pub struct SingleInstance {
    handle: HANDLE,
}

/// Result of attempting to become the single running Freefall GUI instance.
pub enum SingleInstanceResult {
    /// This process owns the mutex and should start the tray + UI shell.
    Primary(SingleInstance),
    /// Another `Freefall.exe` is already running and was signaled to reopen its
    /// Command Box. This process should exit cleanly with code 0.
    AlreadyRunning { signaled: bool },
}

impl SingleInstance {
    /// Acquire the named per-session mutex. If another instance already holds
    /// it, post the registered reopen message to its tray host window so its
    /// Command Box focuses/opens immediately.
    pub fn acquire_or_signal_existing() -> Result<SingleInstanceResult, String> {
        let mutex_name = HSTRING::from(SINGLE_INSTANCE_MUTEX);
        // SAFETY: CreateMutexW with a valid NUL-terminated UTF-16 name.
        let handle = unsafe { CreateMutexW(None, false, PCWSTR(mutex_name.as_ptr())) }
            .map_err(|e| format!("CreateMutexW: {e}"))?;
        // SAFETY: immediate GetLastError after CreateMutexW detects an existing instance.
        let exists = unsafe { GetLastError() == ERROR_ALREADY_EXISTS };
        if exists {
            let signaled = signal_existing_instance();
            // SAFETY: close duplicate handle since we are not the primary instance.
            unsafe {
                let _ = CloseHandle(handle);
            }
            return Ok(SingleInstanceResult::AlreadyRunning { signaled });
        }
        Ok(SingleInstanceResult::Primary(Self { handle }))
    }
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        // SAFETY: closes the owned mutex handle once.
        unsafe {
            let _ = CloseHandle(self.handle);
        }
    }
}

fn signal_existing_instance() -> bool {
    let class_w = HSTRING::from(TRAY_WINDOW_CLASS);
    let msg_w = HSTRING::from(REOPEN_MESSAGE_NAME);
    // SAFETY: finds existing hidden tray host window and posts registered reopen message.
    unsafe {
        let msg_id = RegisterWindowMessageW(PCWSTR(msg_w.as_ptr()));
        if msg_id == 0 {
            return false;
        }
        let Ok(hwnd) = FindWindowW(PCWSTR(class_w.as_ptr()), PCWSTR::null()) else {
            return false;
        };
        PostMessageW(Some(hwnd), msg_id, WPARAM(0), LPARAM(0)).is_ok()
    }
}

/// Live state reflected in the tray icon, tooltip, and right-click menu.
#[derive(Debug, Clone)]
pub struct TrayViewState {
    pub status: TrayStatus,
    pub tooltip: String,
    pub mode: InputMode,
    pub drive_consent: bool,
    pub update_menu_title: String,
    pub update_menu_enabled: bool,
    pub rollback_version: Option<String>,
}

impl Default for TrayViewState {
    fn default() -> Self {
        Self {
            status: TrayStatus::Disconnected,
            tooltip: "Freefall: hold Ctrl+Space to talk. Not sending anything.".to_string(),
            mode: InputMode::Background,
            drive_consent: false,
            update_menu_title: "Check for Updates…".to_string(),
            update_menu_enabled: true,
            rollback_version: None,
        }
    }
}

/// Actions emitted from tray icon clicks, context menu choices, or single-instance reopen.
#[derive(Debug, Clone, PartialEq)]
pub enum TrayAction {
    TogglePopover { icon_rect: Option<Rect> },
    OpenCommandBox,
    ReopenCommandBox,
    SelectMode(InputMode),
    CheckForUpdates,
    RollbackUpdate,
    OpenSettings,
    OpenHistory,
    Quit,
}

/// Dynamically generate a 32-bit ARGB Win32 `HICON` for `status` using our
/// Canopy Drop outline + status dot renderer. Caller owns the returned `HICON`
/// and must destroy it with `DestroyIcon`.
pub fn build_status_hicon(status: TrayStatus, dark_taskbar: bool, size_px: u32) -> Result<HICON, String> {
    let size = size_px.clamp(16, 64);
    let canvas = render_tray_icon_canvas(status, dark_taskbar, size);
    let bgra = canvas.to_bgra_premultiplied();

    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size as i32,
            biHeight: -(size as i32), // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    // SAFETY: creates a 32-bit DIB color bitmap + 1-bit empty mask, builds an HICON
    // via CreateIconIndirect, and immediately releases both temporary bitmaps.
    unsafe {
        let mut bits: *mut c_void = null_mut();
        let color_bmp: HBITMAP = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
            .map_err(|e| format!("CreateDIBSection: {e}"))?;
        if bits.is_null() {
            let _ = DeleteObject(color_bmp.into());
            return Err("CreateDIBSection returned null pixel buffer".into());
        }
        std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits as *mut u8, bgra.len());

        // Zero-initialized 1-bit monochrome mask (WORD-aligned rows) so alpha comes solely from the 32bpp DIB.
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
            return Err("CreateBitmap failed for tray icon mask".into());
        }

        let icon_info = ICONINFO {
            fIcon: TRUE,
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask_bmp,
            hbmColor: color_bmp,
        };
        let icon = CreateIconIndirect(&icon_info).map_err(|e| format!("CreateIconIndirect: {e}"));
        let _ = DeleteObject(color_bmp.into());
        let _ = DeleteObject(mask_bmp.into());
        icon
    }
}

struct TrayBox {
    hwnd: HWND,
    state: TrayViewState,
    dark_taskbar: bool,
    hicon: HICON,
    reopen_msg: u32,
    taskbar_created_msg: u32,
    on_action: Box<dyn FnMut(TrayAction)>,
}

impl TrayBox {
    fn notify_data(&self) -> NOTIFYICONDATAW {
        let mut nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_ICON_UID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP,
            uCallbackMessage: WM_TRAY_CALLBACK,
            hIcon: self.hicon,
            ..Default::default()
        };
        // Copy UTF-16 tooltip safely into fixed 128-unit `szTip` buffer without splitting a surrogate pair.
        let mut written = 0usize;
        for src in self.state.tooltip.encode_utf16().take(127) {
            nid.szTip[written] = src;
            written += 1;
        }
        if written == 127 && (0xD800..=0xDBFF).contains(&nid.szTip[126]) {
            nid.szTip[126] = 0;
        }
        nid
    }

    fn add_icon(&self) -> Result<(), String> {
        let mut nid = self.notify_data();
        // SAFETY: valid NOTIFYICONDATAW with initialized cbSize and live HWND/HICON.
        unsafe {
            if !Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
                return Err("Shell_NotifyIconW(NIM_ADD) failed".into());
            }
            nid.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            let _ = Shell_NotifyIconW(NIM_SETVERSION, &nid);
        }
        Ok(())
    }

    fn modify_icon(&self) {
        let nid = self.notify_data();
        // SAFETY: valid NOTIFYICONDATAW matching added icon.
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    fn delete_icon(&self) {
        let nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_ICON_UID,
            ..Default::default()
        };
        // SAFETY: removes registered icon.
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        }
    }

    fn icon_rect(&self) -> Option<Rect> {
        let id = NOTIFYICONIDENTIFIER {
            cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_ICON_UID,
            ..Default::default()
        };
        // SAFETY: queries current tray icon screen bounds.
        let rect: RECT = unsafe { Shell_NotifyIconGetRect(&id).ok()? };
        Some(rect_from_win32(rect))
    }

    fn show_context_menu(&mut self) {
        // SAFETY: creates native popup menu, tracks selection synchronously, and destroys menu.
        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return;
            };
            let Ok(mode_menu) = CreatePopupMenu() else {
                let _ = DestroyMenu(menu);
                return;
            };

            let append_str = |m, flags, id: usize, text: &str| {
                let w = HSTRING::from(text);
                let _ = AppendMenuW(m, flags, id, PCWSTR(w.as_ptr()));
            };

            append_str(menu, MF_STRING, ID_OPEN_FREEFALL as usize, "Open Freefall");
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());

            // Mode submenu: Dry-run / Background / Drive (gated) / Guide.
            for (mode, id) in [
                (InputMode::DryRun, ID_MODE_DRY_RUN),
                (InputMode::Background, ID_MODE_BACKGROUND),
                (InputMode::Drive, ID_MODE_DRIVE),
                (InputMode::Guide, ID_MODE_GUIDE),
            ] {
                let mut flags = MF_STRING;
                if self.state.mode == mode {
                    flags |= MF_CHECKED;
                }
                if mode == InputMode::Drive && !self.state.drive_consent {
                    flags |= MF_GRAYED;
                }
                append_str(mode_menu, flags, id as usize, mode.title());
            }
            append_str(menu, MF_POPUP, mode_menu.0 as usize, "Mode");

            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let upd_flags = if self.state.update_menu_enabled {
                MF_STRING
            } else {
                MF_STRING | MF_GRAYED
            };
            append_str(
                menu,
                upd_flags,
                ID_CHECK_UPDATES as usize,
                &self.state.update_menu_title,
            );
            if let Some(old) = &self.state.rollback_version {
                append_str(
                    menu,
                    MF_STRING,
                    ID_ROLLBACK as usize,
                    &format!("Go back to Freefall {old}…"),
                );
            }
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            append_str(menu, MF_STRING, ID_HISTORY as usize, "History…");
            append_str(menu, MF_STRING, ID_SETTINGS as usize, "Settings…");
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            append_str(menu, MF_STRING, ID_QUIT as usize, "Quit Freefall");

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            // Microsoft documented pattern so clicking outside closes the tray menu.
            let _ = SetForegroundWindow(self.hwnd);
            let cmd = TrackPopupMenuEx(
                menu,
                (TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_LEFTALIGN | TPM_BOTTOMALIGN).0,
                pt.x,
                pt.y,
                self.hwnd,
                None,
            );
            let _ = PostMessageW(Some(self.hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(menu);

            let action = match cmd.0 as u32 {
                ID_OPEN_FREEFALL => Some(TrayAction::OpenCommandBox),
                ID_MODE_DRY_RUN => Some(TrayAction::SelectMode(InputMode::DryRun)),
                ID_MODE_BACKGROUND => Some(TrayAction::SelectMode(InputMode::Background)),
                ID_MODE_DRIVE => Some(TrayAction::SelectMode(InputMode::Drive)),
                ID_MODE_GUIDE => Some(TrayAction::SelectMode(InputMode::Guide)),
                ID_CHECK_UPDATES => Some(TrayAction::CheckForUpdates),
                ID_ROLLBACK => Some(TrayAction::RollbackUpdate),
                ID_HISTORY => Some(TrayAction::OpenHistory),
                ID_SETTINGS => Some(TrayAction::OpenSettings),
                ID_QUIT => Some(TrayAction::Quit),
                _ => None,
            };
            if let Some(act) = action {
                (self.on_action)(act);
            }
        }
    }
}

/// Owned Windows System Tray controller (`Shell_NotifyIconW`).
pub struct TrayController {
    hwnd: HWND,
}

impl TrayController {
    /// Register the hidden tray host window and add the Canopy system tray icon.
    pub fn create(initial: TrayViewState, on_action: impl FnMut(TrayAction) + 'static) -> Result<Self, String> {
        register_tray_class()?;
        let dark = read_taskbar_dark();
        let hicon = build_status_hicon(initial.status, dark, 32)?;

        let reopen_w = HSTRING::from(REOPEN_MESSAGE_NAME);
        let taskbar_w = HSTRING::from(TASKBAR_CREATED_NAME);
        // SAFETY: registers unique Windows broadcast/IPC messages.
        let (reopen_msg, taskbar_created_msg) = unsafe {
            (
                RegisterWindowMessageW(PCWSTR(reopen_w.as_ptr())),
                RegisterWindowMessageW(PCWSTR(taskbar_w.as_ptr())),
            )
        };

        let boxed = Box::new(TrayBox {
            hwnd: HWND(null_mut()),
            state: initial,
            dark_taskbar: dark,
            hicon,
            reopen_msg,
            taskbar_created_msg,
            on_action: Box::new(on_action),
        });
        let raw = Box::into_raw(boxed);

        let class_w = HSTRING::from(TRAY_WINDOW_CLASS);
        // SAFETY: creates a hidden message-only-capable top-level window (top-level so it
        // receives TaskbarCreated broadcasts and FindWindowW locates it on reopen!).
        let hwnd = unsafe {
            let hinst = GetModuleHandleW(None).map_err(|e| format!("GetModuleHandleW: {e}"))?;
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(class_w.as_ptr()),
                PCWSTR::null(),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                None,
                None,
                Some(hinst.into()),
                Some(raw as *const c_void),
            )
        };
        let hwnd = match hwnd {
            Ok(h) => h,
            Err(e) => {
                // SAFETY: CreateWindowExW failed before WM_NCDESTROY; free TrayBox and HICON.
                unsafe {
                    let b = Box::from_raw(raw);
                    let _ = DestroyIcon(b.hicon);
                }
                return Err(format!("CreateWindowExW(tray): {e}"));
            }
        };

        // SAFETY: TrayBox is alive inside GWLP_USERDATA on this thread.
        unsafe {
            let tb = &mut *raw;
            tb.hwnd = hwnd;
            if let Err(e) = tb.add_icon() {
                let _ = DestroyWindow(hwnd);
                return Err(e);
            }
        }

        Ok(Self { hwnd })
    }

    /// Update the live status icon, tooltip, and context-menu state.
    pub fn update(&self, next: TrayViewState) -> Result<(), String> {
        // SAFETY: reads TrayBox pointer owned by this thread's tray window.
        let ptr = unsafe { GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut TrayBox };
        if ptr.is_null() {
            return Err("tray window already destroyed".into());
        }
        let tb = unsafe { &mut *ptr };
        let dark = read_taskbar_dark();
        let icon_changed = tb.state.status != next.status || tb.dark_taskbar != dark;
        tb.state = next;
        tb.dark_taskbar = dark;
        if icon_changed {
            let new_icon = build_status_hicon(tb.state.status, dark, 32)?;
            let old = std::mem::replace(&mut tb.hicon, new_icon);
            tb.modify_icon();
            // SAFETY: destroys replaced HICON after Shell_NotifyIconW copied it.
            unsafe {
                let _ = DestroyIcon(old);
            }
        } else {
            tb.modify_icon();
        }
        Ok(())
    }

    /// Current screen rect of the tray icon for anchoring the `360px` Popover.
    pub fn icon_rect(&self) -> Option<Rect> {
        let ptr = unsafe { GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut TrayBox };
        if ptr.is_null() {
            return None;
        }
        unsafe { (&*ptr).icon_rect() }
    }
}

impl Drop for TrayController {
    fn drop(&mut self) {
        // SAFETY: destroys hidden tray host window if still live; WM_NCDESTROY deletes icon and frees TrayBox.
        unsafe {
            if !self.hwnd.0.is_null() && IsWindow(Some(self.hwnd)).as_bool() {
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }
}

fn register_tray_class() -> Result<(), String> {
    static ONCE: std::sync::OnceLock<Result<(), String>> = std::sync::OnceLock::new();
    ONCE.get_or_init(|| {
        let class_w = HSTRING::from(TRAY_WINDOW_CLASS);
        // SAFETY: registers hidden tray host window class once.
        unsafe {
            let hinst = GetModuleHandleW(None).map_err(|e| format!("GetModuleHandleW: {e}"))?;
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(tray_wnd_proc),
                hInstance: hinst.into(),
                lpszClassName: PCWSTR(class_w.as_ptr()),
                ..Default::default()
            };
            if RegisterClassExW(&wc) == 0 {
                return Err("RegisterClassExW failed for FreefallTrayHostWindow".into());
            }
        }
        Ok(())
    })
    .clone()
}

unsafe extern "system" fn tray_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        // SAFETY: installs TrayBox pointer from CREATESTRUCTW.
        unsafe {
            let cs = &*(lparam.0 as *const windows::Win32::UI::WindowsAndMessaging::CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        }
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }

    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TrayBox };
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }

    if msg == WM_NCDESTROY {
        // SAFETY: removes tray icon, frees HICON, and drops TrayBox cleanly.
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            let tb = Box::from_raw(ptr);
            tb.delete_icon();
            let _ = DestroyIcon(tb.hicon);
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
    }

    let tb = unsafe { &mut *ptr };

    if tb.reopen_msg != 0 && msg == tb.reopen_msg {
        (tb.on_action)(TrayAction::ReopenCommandBox);
        return LRESULT(0);
    }
    if tb.taskbar_created_msg != 0 && msg == tb.taskbar_created_msg {
        let _ = tb.add_icon();
        return LRESULT(0);
    }
    if msg == WM_SETTINGCHANGE {
        let dark = read_taskbar_dark();
        if dark != tb.dark_taskbar
            && let Ok(new_icon) = build_status_hicon(tb.state.status, dark, 32)
        {
            tb.dark_taskbar = dark;
            let old = std::mem::replace(&mut tb.hicon, new_icon);
            tb.modify_icon();
            // SAFETY: frees replaced HICON after Shell_NotifyIconW copied it.
            unsafe {
                let _ = DestroyIcon(old);
            }
        }
        return LRESULT(0);
    }
    if msg == WM_TRAY_CALLBACK {
        let event = (lparam.0 & 0xFFFF) as u32;
        if event == WM_LBUTTONUP || event == NIN_SELECT || event == NIN_KEYSELECT_MSG {
            let rect = tb.icon_rect();
            (tb.on_action)(TrayAction::TogglePopover { icon_rect: rect });
            return LRESULT(0);
        }
        if event == WM_RBUTTONUP || event == WM_CONTEXTMENU {
            tb.show_context_menu();
            return LRESULT(0);
        }
    }

    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}
