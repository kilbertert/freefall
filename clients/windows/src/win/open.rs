//! Windows native implementation for `open "<target>"` and PNG clipboard copy:
//! - Known folders via `SHGetKnownFolderPath`.
//! - Installed app discovery across running processes, Registry `App Paths`,
//!   Start Menu `.lnk` shortcuts (`open_target::parse_lnk_target`), `%ProgramFiles%`,
//!   `%ProgramFiles(x86)%`, and `%LOCALAPPDATA%\Programs`.
//! - Registered browser verification across `StartMenuInternet` and
//!   `RegisteredApplications` / `URLAssociations` (requires BOTH `http` and `https`).
//! - Focus-respecting launch via `ShellExecuteExW` (`SW_SHOWNOACTIVATE` in
//!   Background mode, `SW_SHOWNORMAL` in Drive mode; folders always open in
//!   `explorer.exe`).
//! - Clipboard PNG + `CF_DIB` write via `OpenClipboard` / `SetClipboardData`
//!   and WIC PNG decoding (`<= 12 MiB` safety cap).

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, RPC_E_CHANGED_MODE, S_FALSE, S_OK};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppBGRA, IWICImagingFactory, WICBitmapDitherTypeNone,
    WICBitmapPaletteTypeCustom, WICDecodeMetadataCacheOnLoad,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, REG_EXPAND_SZ, REG_SZ, REG_VALUE_TYPE, RegCloseKey,
    RegEnumKeyExW, RegEnumValueW, RegOpenKeyExW, RegQueryValueExW,
};
use windows::Win32::UI::Shell::{
    FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music, FOLDERID_Pictures, FOLDERID_Profile,
    FOLDERID_ProgramFiles, FOLDERID_Public, FOLDERID_Videos, KNOWN_FOLDER_FLAG, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC,
    SHELLEXECUTEINFOW, SHGetKnownFolderPath, ShellExecuteExW,
};
use windows::core::{GUID, PCWSTR, PWSTR};

use super::probe;
use crate::frame::{self, Bgra};
use crate::open_target::{self, AppEntry, AppSource, KnownFolders, OpenTarget, ShowWindow};

/// Standard Win32 `CF_DIB` clipboard format id.
const CF_DIB: u32 = 8;

fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

fn known_folder_path(id: &GUID) -> Option<String> {
    // SAFETY: SHGetKnownFolderPath allocates a COM task string freed below.
    unsafe {
        let raw = SHGetKnownFolderPath(id, KNOWN_FOLDER_FLAG(0), None).ok()?;
        let text = raw.to_string().ok();
        CoTaskMemFree(Some(raw.0 as *const _));
        text.filter(|s| !s.is_empty())
    }
}

/// Query Windows Known Folders via `SHGetKnownFolderPath` with environment fallbacks.
pub fn known_folders() -> KnownFolders {
    let home = known_folder_path(&FOLDERID_Profile)
        .or_else(|| std::env::var("USERPROFILE").ok())
        .unwrap_or_default();
    let program_files = known_folder_path(&FOLDERID_ProgramFiles)
        .or_else(|| std::env::var("ProgramFiles").ok())
        .unwrap_or_else(|| r"C:\Program Files".into());
    let public = known_folder_path(&FOLDERID_Public)
        .or_else(|| std::env::var("PUBLIC").ok())
        .or_else(|| {
            Path::new(&home)
                .parent()
                .map(|p| p.join("Public").to_string_lossy().into_owned())
        })
        .unwrap_or_default();
    let fallback = KnownFolders::from_profile(&home, &program_files, &public);
    KnownFolders {
        home,
        desktop: known_folder_path(&FOLDERID_Desktop).unwrap_or(fallback.desktop),
        documents: known_folder_path(&FOLDERID_Documents).unwrap_or(fallback.documents),
        downloads: known_folder_path(&FOLDERID_Downloads).unwrap_or(fallback.downloads),
        pictures: known_folder_path(&FOLDERID_Pictures).unwrap_or(fallback.pictures),
        music: known_folder_path(&FOLDERID_Music).unwrap_or(fallback.music),
        videos: known_folder_path(&FOLDERID_Videos).unwrap_or(fallback.videos),
        public,
        programs: program_files,
    }
}

/// True ONLY when `path` is an existing plain directory (never a file or executable).
pub fn is_plain_folder(path: &str) -> bool {
    if path.is_empty() || path.contains('\0') {
        return false;
    }
    std::fs::metadata(path).is_ok_and(|m| m.is_dir())
}

struct RegKey(HKEY);

impl Drop for RegKey {
    fn drop(&mut self) {
        // SAFETY: handle came from RegOpenKeyExW and is closed once.
        unsafe {
            let _ = RegCloseKey(self.0);
        }
    }
}

fn reg_open(root: HKEY, subkey: &str) -> Option<RegKey> {
    let w = to_wide(subkey);
    let mut handle = HKEY::default();
    // SAFETY: valid null-terminated wide string and out handle.
    let status = unsafe { RegOpenKeyExW(root, PCWSTR(w.as_ptr()), Some(0), KEY_READ, &mut handle) };
    status.is_ok().then_some(RegKey(handle))
}

fn reg_read_string(key: HKEY, value_name: Option<&str>) -> Option<String> {
    let name_w = value_name.map(to_wide);
    let name_ptr = name_w.as_ref().map_or(PCWSTR::null(), |v| PCWSTR(v.as_ptr()));
    let mut kind = REG_VALUE_TYPE::default();
    let mut len = 0u32;
    // SAFETY: queries required buffer size first.
    let status = unsafe { RegQueryValueExW(key, name_ptr, None, Some(&mut kind), None, Some(&mut len)) };
    if status.is_err() || len == 0 || (kind != REG_SZ && kind != REG_EXPAND_SZ) {
        return None;
    }
    let mut buf = vec![0u16; (len as usize).div_ceil(2)];
    let mut byte_len = (buf.len() * 2) as u32;
    // SAFETY: buf is valid for byte_len bytes.
    let status = unsafe {
        RegQueryValueExW(
            key,
            name_ptr,
            None,
            Some(&mut kind),
            Some(buf.as_mut_ptr() as *mut u8),
            Some(&mut byte_len),
        )
    };
    if status.is_err() {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let raw = String::from_utf16_lossy(&buf[..end]);
    let expanded = if kind == REG_EXPAND_SZ {
        expand_env_vars(&raw)
    } else {
        raw
    };
    Some(expanded)
}

fn reg_enum_subkeys(key: HKEY) -> Vec<String> {
    let mut out = Vec::new();
    let mut index = 0u32;
    loop {
        let mut buf = [0u16; 256];
        let mut len = buf.len() as u32;
        // SAFETY: valid buffer for subkey name enumeration.
        let status = unsafe {
            RegEnumKeyExW(
                key,
                index,
                Some(PWSTR(buf.as_mut_ptr())),
                &mut len,
                None,
                None,
                None,
                None,
            )
        };
        if status.is_err() {
            break;
        }
        out.push(String::from_utf16_lossy(&buf[..len as usize]));
        index += 1;
    }
    out
}

fn reg_enum_string_values(key: HKEY) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut index = 0u32;
    loop {
        let mut name_buf = [0u16; 256];
        let mut name_len = name_buf.len() as u32;
        let mut kind = 0u32;
        let mut data_buf = [0u16; 512];
        let mut data_bytes = (data_buf.len() * 2) as u32;
        // SAFETY: valid buffers for registry value enumeration.
        let status = unsafe {
            RegEnumValueW(
                key,
                index,
                Some(PWSTR(name_buf.as_mut_ptr())),
                &mut name_len,
                None,
                Some(&mut kind),
                Some(data_buf.as_mut_ptr() as *mut u8),
                Some(&mut data_bytes),
            )
        };
        if status.is_err() {
            break;
        }
        if kind == REG_SZ.0 || kind == REG_EXPAND_SZ.0 {
            let name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
            let units = (data_bytes as usize) / 2;
            let slice = &data_buf[..units.min(data_buf.len())];
            let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
            let raw = String::from_utf16_lossy(&slice[..end]);
            let val = if kind == REG_EXPAND_SZ.0 {
                expand_env_vars(&raw)
            } else {
                raw
            };
            out.push((name, val));
        }
        index += 1;
    }
    out
}

fn expand_env_vars(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        if let Some(end) = after.find('%') {
            let var = &after[..end];
            if !var.is_empty()
                && let Ok(val) = std::env::var(var)
            {
                out.push_str(&val);
                rest = &after[end + 1..];
                continue;
            }
        }
        out.push('%');
        rest = after;
    }
    out.push_str(rest);
    out
}

/// Extract the executable path from a Windows command line (quoted or unquoted),
/// delegating to the pure OS-neutral parser in [`open_target::extract_command_exe`].
fn extract_command_exe(cmd: &str) -> Option<String> {
    open_target::extract_command_exe(cmd)
}

fn exe_stem_of(path: &str) -> String {
    Path::new(path)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string()
}

fn resolve_lnk_target(lnk_path: &Path) -> Option<String> {
    // Cap shortcut reads at 1 MiB to avoid reading unusual files.
    let meta = std::fs::metadata(lnk_path).ok()?;
    if meta.len() > 1_048_576 {
        return None;
    }
    let bytes = std::fs::read(lnk_path).ok()?;
    let raw = open_target::parse_lnk_target(&bytes)?;
    let expanded = expand_env_vars(&raw);
    if expanded.to_ascii_lowercase().ends_with(".exe") {
        Some(open_target::normalize_folder_path(&expanded))
    } else {
        None
    }
}

fn is_uninstaller_name(stem: &str) -> bool {
    let low = stem.to_ascii_lowercase();
    low.starts_with("unins") || low == "uninstall" || low == "update" || low == "squirrel"
}

fn scan_start_menu_dir(dir: &Path, depth: usize, out: &mut Vec<AppEntry>) {
    if depth == 0 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_dir() {
            scan_start_menu_dir(&path, depth - 1, out);
        } else if ft.is_file()
            && path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
            && let Some(target) = resolve_lnk_target(&path)
        {
            let display = path.file_stem().and_then(|s| s.to_str()).map(str::to_string);
            let exe_stem = exe_stem_of(&target);
            if !exe_stem.is_empty() && !is_uninstaller_name(&exe_stem) {
                out.push(AppEntry {
                    path: target,
                    exe_stem,
                    display_name: display,
                    app_id: None,
                    reg_key: None,
                    source: AppSource::StartMenuShortcut,
                });
            }
        }
    }
}

fn scan_exe_dir(dir: &Path, depth: usize, source: AppSource, out: &mut Vec<AppEntry>) {
    if depth == 0 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_dir() {
            scan_exe_dir(&path, depth - 1, source, out);
        } else if ft.is_file()
            && path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
        {
            let exe_stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("").to_string();
            if !exe_stem.is_empty() && !is_uninstaller_name(&exe_stem) {
                out.push(AppEntry {
                    path: path.to_string_lossy().into_owned(),
                    exe_stem,
                    display_name: None,
                    app_id: None,
                    reg_key: None,
                    source,
                });
            }
        }
    }
}

/// Discover installed and running Windows applications across all standard Windows sources:
/// running processes, Registry `App Paths`, Start Menu `.lnk` shortcuts, `%ProgramFiles%`,
/// `%ProgramFiles(x86)%`, and `%LOCALAPPDATA%\Programs`.
pub fn discover_apps() -> Vec<AppEntry> {
    let mut out = Vec::new();

    // 1. Running visible top-level windows.
    for w in probe::raw_windows() {
        if !w.visible {
            continue;
        }
        let (pid, _) = crate::winlist::owner(&w);
        if let Some(path) = probe::image_path(pid) {
            let exe_stem = exe_stem_of(&path);
            if !exe_stem.is_empty() {
                out.push(AppEntry {
                    path,
                    exe_stem,
                    display_name: None,
                    app_id: None,
                    reg_key: None,
                    source: AppSource::RunningProcess,
                });
            }
        }
    }

    // 2. Registry App Paths (HKCU + HKLM).
    const APP_PATHS: &str = r"Software\Microsoft\Windows\CurrentVersion\App Paths";
    for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        if let Some(parent) = reg_open(root, APP_PATHS) {
            for sub in reg_enum_subkeys(parent.0) {
                let full_sub = format!(r"{APP_PATHS}\{sub}");
                if let Some(key) = reg_open(root, &full_sub)
                    && let Some(raw_cmd) = reg_read_string(key.0, None)
                    && let Some(path) = extract_command_exe(&raw_cmd)
                {
                    let exe_stem = exe_stem_of(&path);
                    if !exe_stem.is_empty() {
                        out.push(AppEntry {
                            path,
                            exe_stem,
                            display_name: None,
                            app_id: None,
                            reg_key: Some(sub),
                            source: AppSource::RegistryAppPath,
                        });
                    }
                }
            }
        }
    }

    // 3. Start Menu shortcuts (.lnk) for current user and all users.
    for base in [
        std::env::var("APPDATA")
            .ok()
            .map(|p| PathBuf::from(p).join(r"Microsoft\Windows\Start Menu\Programs")),
        std::env::var("ProgramData")
            .ok()
            .map(|p| PathBuf::from(p).join(r"Microsoft\Windows\Start Menu\Programs")),
    ]
    .into_iter()
    .flatten()
    {
        scan_start_menu_dir(&base, 3, &mut out);
    }

    // 4. Program Files, Program Files (x86), and %LOCALAPPDATA%\Programs.
    for env_key in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Ok(dir) = std::env::var(env_key) {
            scan_exe_dir(Path::new(&dir), 2, AppSource::ProgramFiles, &mut out);
        }
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let dir = PathBuf::from(local).join("Programs");
        scan_exe_dir(&dir, 2, AppSource::LocalAppDataPrograms, &mut out);
    }

    out
}

fn progid_matches_exe(root: HKEY, progid: &str, want: &str) -> bool {
    let cmd_key = format!(r"Software\Classes\{progid}\shell\open\command");
    reg_open(root, &cmd_key)
        .and_then(|k| reg_read_string(k.0, None))
        .and_then(|c| extract_command_exe(&c))
        .is_some_and(|exe| exe.eq_ignore_ascii_case(want))
}

/// True ONLY when `exe_path` is registered in Windows `StartMenuInternet` or
/// `RegisteredApplications` as a browser handling BOTH `http` AND `https` URL associations.
pub fn is_registered_browser(exe_path: &str) -> bool {
    let want = open_target::normalize_folder_path(exe_path);
    if want.is_empty() {
        return false;
    }
    const CLIENTS: &str = r"Software\Clients\StartMenuInternet";
    for root in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        if let Some(parent) = reg_open(root, CLIENTS) {
            for browser in reg_enum_subkeys(parent.0) {
                let cmd_sub = format!(r"{CLIENTS}\{browser}\shell\open\command");
                let Some(cmd_key) = reg_open(root, &cmd_sub) else {
                    continue;
                };
                let Some(reg_exe) = reg_read_string(cmd_key.0, None).and_then(|c| extract_command_exe(&c)) else {
                    continue;
                };
                if !reg_exe.eq_ignore_ascii_case(&want) {
                    continue;
                }
                let assoc_sub = format!(r"{CLIENTS}\{browser}\Capabilities\URLAssociations");
                if let Some(assoc_key) = reg_open(root, &assoc_sub) {
                    let has_http = reg_read_string(assoc_key.0, Some("http")).is_some_and(|v| !v.is_empty());
                    let has_https = reg_read_string(assoc_key.0, Some("https")).is_some_and(|v| !v.is_empty());
                    if has_http && has_https {
                        return true;
                    }
                }
            }
        }
        // Fallback: Software\RegisteredApplications -> Capabilities\URLAssociations
        if let Some(reg_apps) = reg_open(root, r"Software\RegisteredApplications") {
            for (_, caps_path) in reg_enum_string_values(reg_apps.0) {
                let assoc_sub = format!(r"{caps_path}\URLAssociations");
                let Some(assoc_key) = reg_open(root, &assoc_sub) else {
                    continue;
                };
                let (Some(http_id), Some(https_id)) = (
                    reg_read_string(assoc_key.0, Some("http")),
                    reg_read_string(assoc_key.0, Some("https")),
                ) else {
                    continue;
                };
                let http_ok = progid_matches_exe(HKEY_CURRENT_USER, &http_id, &want)
                    || progid_matches_exe(HKEY_LOCAL_MACHINE, &http_id, &want);
                let https_ok = progid_matches_exe(HKEY_CURRENT_USER, &https_id, &want)
                    || progid_matches_exe(HKEY_LOCAL_MACHINE, &https_id, &want);
                if http_ok && https_ok {
                    return true;
                }
            }
        }
    }
    false
}

/// Launch a resolved `OpenTarget` using `ShellExecuteExW`.
///
/// - `ShowWindow::NoActivate` (`SW_SHOWNOACTIVATE`) in Background mode so focus is not stolen.
/// - `ShowWindow::Normal` (`SW_SHOWNORMAL`) in Drive mode to bring the window forward.
/// - Folders always launch via `explorer.exe` (never a folder's arbitrary default handler).
pub fn launch(target: &OpenTarget, show: ShowWindow) -> Result<Option<String>, String> {
    let verb = to_wide("open");
    let (file_w, params_w, opened_app) = match target {
        OpenTarget::Folder { path } => {
            let explorer = std::env::var("SystemRoot")
                .map(|r| format!(r"{}\explorer.exe", r.trim_end_matches(['\\', '/'])))
                .unwrap_or_else(|_| r"C:\Windows\explorer.exe".into());
            let quoted = open_target::quote_win32_arg(path);
            (to_wide(&explorer), Some(to_wide(&quoted)), None)
        }
        OpenTarget::App { path, display_name } => {
            let label = display_name
                .clone()
                .filter(|s| !s.is_empty())
                .or_else(|| Some(exe_stem_of(path)));
            (to_wide(path), None, label)
        }
        OpenTarget::Link { url, browser } => {
            if let Some(browser_exe) = browser {
                let quoted = open_target::quote_win32_arg(url);
                (to_wide(browser_exe), Some(to_wide(&quoted)), None)
            } else {
                (to_wide(url), None, None)
            }
        }
    };

    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
        lpVerb: PCWSTR(verb.as_ptr()),
        lpFile: PCWSTR(file_w.as_ptr()),
        lpParameters: params_w.as_ref().map_or(PCWSTR::null(), |p| PCWSTR(p.as_ptr())),
        nShow: show.win32_sw(),
        ..Default::default()
    };

    // SAFETY: SHELLEXECUTEINFOW points to valid null-terminated wide buffers alive for the call.
    unsafe { ShellExecuteExW(&mut info) }.map_err(|_| "open_failed".to_string())?;
    Ok(opened_app)
}

/// Scoped COM initializer for WIC decoding on any thread (including worker threads
/// where `win::init()` has not been called). Calls `CoUninitialize()` on drop ONLY
/// when this guard succeeded with `S_OK` or `S_FALSE`; tolerates `RPC_E_CHANGED_MODE`
/// on already-initialized STA threads without uninitializing.
struct ComGuard(bool);

impl ComGuard {
    fn init() -> Result<Self, String> {
        // SAFETY: initializes COM on the calling thread; paired with Drop::drop.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr == S_OK || hr == S_FALSE {
            Ok(Self(true))
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self(false))
        } else {
            Err(format!("copy_failed: COM init: {hr:?}"))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: paired with S_OK/S_FALSE from CoInitializeEx on this thread.
            unsafe { CoUninitialize() };
        }
    }
}

/// Decode PNG bytes to packed BGRA via WIC so we can write both `"PNG"` and `CF_DIB` to clipboard.
fn decode_png_to_bgra(png: &[u8]) -> Result<Bgra, String> {
    // Declare `_com` first so all WIC COM interfaces drop BEFORE CoUninitialize().
    let _com = ComGuard::init()?;
    // SAFETY: COM is initialized on this thread; WIC decodes memory buffer into packed 32bpp BGRA.
    unsafe {
        let factory: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| format!("copy_failed: WIC factory: {e}"))?;
        let stream = factory
            .CreateStream()
            .map_err(|e| format!("copy_failed: WIC stream: {e}"))?;
        stream
            .InitializeFromMemory(png)
            .map_err(|e| format!("copy_failed: WIC memory: {e}"))?;
        let decoder = factory
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnLoad)
            .map_err(|e| format!("copy_failed: PNG decode: {e}"))?;
        let frame = decoder
            .GetFrame(0)
            .map_err(|e| format!("copy_failed: PNG frame: {e}"))?;
        let mut width = 0u32;
        let mut height = 0u32;
        frame
            .GetSize(&mut width, &mut height)
            .map_err(|e| format!("copy_failed: PNG size: {e}"))?;
        if width == 0 || height == 0 {
            return Err("copy_failed: empty PNG".into());
        }
        let converter = factory
            .CreateFormatConverter()
            .map_err(|e| format!("copy_failed: WIC converter: {e}"))?;
        converter
            .Initialize(
                &frame,
                &GUID_WICPixelFormat32bppBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .map_err(|e| format!("copy_failed: WIC convert init: {e}"))?;
        let stride = width
            .checked_mul(4)
            .ok_or_else(|| "copy_failed: PNG stride overflow".to_string())?;
        let total = (stride as usize)
            .checked_mul(height as usize)
            .ok_or_else(|| "copy_failed: PNG buffer overflow".to_string())?;
        let mut data = vec![0u8; total];
        converter
            .CopyPixels(std::ptr::null(), stride, &mut data)
            .map_err(|e| format!("copy_failed: WIC copy pixels: {e}"))?;
        Ok(Bgra { width, height, data })
    }
}

unsafe fn set_clipboard_bytes(format: u32, bytes: &[u8]) -> Result<(), String> {
    // SAFETY: allocates movable global memory, copies bytes, hands ownership to Windows clipboard.
    unsafe {
        let hmem: HGLOBAL = GlobalAlloc(GMEM_MOVEABLE, bytes.len()).map_err(|_| "copy_failed".to_string())?;
        let ptr = GlobalLock(hmem);
        if ptr.is_null() {
            let _ = GlobalFree(Some(hmem));
            return Err("copy_failed".into());
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr as *mut u8, bytes.len());
        let _ = GlobalUnlock(hmem);
        if SetClipboardData(format, Some(HANDLE(hmem.0))).is_err() {
            let _ = GlobalFree(Some(hmem));
            return Err("copy_failed".into());
        }
        Ok(())
    }
}

struct ClipboardGuard;

impl Drop for ClipboardGuard {
    fn drop(&mut self) {
        // SAFETY: paired with successful OpenClipboard.
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

/// Write a validated PNG image (`<= 12 MiB`) to the Windows clipboard in BOTH
/// registered `"PNG"` format and `CF_DIB` for universal Windows app compatibility.
/// Rejects corrupt PNG payloads that WIC cannot decode (1:1 with macOS `NSImage(data:)` check).
pub fn write_clipboard_png(png: &[u8]) -> Result<(), String> {
    frame::validate_clipboard_png(png)?;
    let img = decode_png_to_bgra(png)?;
    let dib_bytes = frame::bgra_to_dib(&img);
    let png_fmt_name = to_wide("PNG");
    // SAFETY: standard Win32 clipboard sequence; ClipboardGuard guarantees CloseClipboard.
    unsafe {
        let png_fmt = RegisterClipboardFormatW(PCWSTR(png_fmt_name.as_ptr()));
        let mut opened = false;
        for attempt in 0..5 {
            if OpenClipboard(None).is_ok() {
                opened = true;
                break;
            }
            if attempt < 4 {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        if !opened {
            return Err("copy_failed".into());
        }
        let _guard = ClipboardGuard;
        EmptyClipboard().map_err(|_| "copy_failed".to_string())?;
        let mut wrote = false;
        if png_fmt != 0 && set_clipboard_bytes(png_fmt, png).is_ok() {
            wrote = true;
        }
        if set_clipboard_bytes(CF_DIB, &dib_bytes).is_ok() {
            wrote = true;
        }
        if !wrote {
            return Err("copy_failed".into());
        }
    }
    Ok(())
}
