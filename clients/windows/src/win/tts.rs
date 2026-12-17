//! Windows spoken-reply backends:
//! - [`SapiSystemSpeech`]: Windows SAPI5 `ISpVoice` on a dedicated STA COM
//!   worker thread with non-XML async queuing (`SPF_ASYNC | SPF_IS_NOT_XML`)
//!   and instant purge (`SPF_PURGEBEFORESPEAK`) on Stop / Esc / PTT press.
//! - [`list_system_voices`]: enumerates installed SAPI5 voices (`SPCAT_VOICES`).
//! - [`WinHttpTtsTransport`]: streams OpenAI `gpt-4o-mini-tts` PCM over HTTPS
//!   via System32 `winhttp.dll` with 20 s timeout and atomic cancellation.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::Media::Speech::{
    ISpObjectToken, ISpObjectTokenCategory, ISpVoice, SPCAT_VOICES, SPF_ASYNC, SPF_IS_NOT_XML, SPF_PURGEBEFORESPEAK,
    SpObjectTokenCategory, SpVoice,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
use windows::core::{PCSTR, PCWSTR, PWSTR, s, w};

use crate::audio::tts::{
    CancelToken, OpenAiTtsRequest, OpenAiTtsTransport, SpeechEngine, SystemVoiceInfo, TtsFetchError,
    normalize_utterance, sapi_rate,
};

struct StaComGuard(bool);

impl StaComGuard {
    fn init() -> Self {
        // SAFETY: initializes STA COM on the worker thread; paired with CoUninitialize on drop.
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        Self(hr.is_ok())
    }
}

impl Drop for StaComGuard {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: balances CoInitializeEx on this thread.
            unsafe { CoUninitialize() };
        }
    }
}

struct CoTaskStr(PWSTR);

impl CoTaskStr {
    fn into_string(self) -> String {
        if self.0.0.is_null() {
            return String::new();
        }
        // SAFETY: COM returns a NUL-terminated UTF-16 string.
        let len = unsafe {
            let mut n = 0usize;
            while *self.0.0.add(n) != 0 {
                n += 1;
            }
            n
        };
        // SAFETY: `len` UTF-16 units precede the NUL terminator.
        let slice = unsafe { std::slice::from_raw_parts(self.0.0, len) };
        String::from_utf16_lossy(slice)
    }
}

impl Drop for CoTaskStr {
    fn drop(&mut self) {
        if !self.0.0.is_null() {
            // SAFETY: pointer allocated by COM task memory allocator.
            unsafe { CoTaskMemFree(Some(self.0.0.cast::<c_void>())) };
        }
    }
}

fn wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Map common Windows hex LCID strings (e.g. `"409"`, `"40C"`) to BCP-47 tags.
fn lcid_hex_to_tag(raw: &str) -> String {
    let first = raw.split(';').next().unwrap_or(raw).trim();
    let Ok(code) = u32::from_str_radix(first, 16) else {
        return first.to_string();
    };
    match code {
        0x0409 => "en-US".into(),
        0x0809 => "en-GB".into(),
        0x0C09 => "en-AU".into(),
        0x1009 => "en-CA".into(),
        0x040C => "fr-FR".into(),
        0x0C0C => "fr-CA".into(),
        0x0407 => "de-DE".into(),
        0x0C0A | 0x040A => "es-ES".into(),
        0x080A => "es-MX".into(),
        0x0416 => "pt-BR".into(),
        0x0816 => "pt-PT".into(),
        0x0410 => "it-IT".into(),
        0x0411 => "ja-JP".into(),
        0x0412 => "ko-KR".into(),
        0x0804 => "zh-CN".into(),
        0x0404 => "zh-TW".into(),
        0x0419 => "ru-RU".into(),
        0x0401 => "ar-SA".into(),
        0x0439 => "hi-IN".into(),
        _ => first.to_string(),
    }
}

/// List installed Windows SAPI5 voices sorted by `(language, name)`.
pub fn list_system_voices() -> Vec<SystemVoiceInfo> {
    let _com = StaComGuard::init();
    let mut voices = Vec::new();
    // SAFETY: COM STA initialized on this thread.
    let Ok(category) =
        (unsafe { CoCreateInstance::<_, ISpObjectTokenCategory>(&SpObjectTokenCategory, None, CLSCTX_ALL) })
    else {
        return voices;
    };
    // SAFETY: read-only category bind to SPCAT_VOICES.
    if unsafe { category.SetId(SPCAT_VOICES, false) }.is_err() {
        return voices;
    }
    // SAFETY: enumerates all voices without opening audio output.
    let Ok(tokens) = (unsafe { category.EnumTokens(PCWSTR::null(), PCWSTR::null()) }) else {
        return voices;
    };
    let mut count: u32 = 0;
    // SAFETY: valid out pointer.
    if unsafe { tokens.GetCount(&mut count) }.is_err() {
        return voices;
    }
    for _ in 0..count {
        let mut token: Option<ISpObjectToken> = None;
        let mut fetched: u32 = 0;
        // SAFETY: fetches one voice token at a time.
        if unsafe { tokens.Next(1, &mut token, Some(&mut fetched)) }.is_err() || fetched == 0 {
            break;
        }
        let Some(token) = token else { continue };
        // SAFETY: GetId returns a CoTaskMem PWSTR freed by CoTaskStr.
        let id = match unsafe { token.GetId() } {
            Ok(p) => CoTaskStr(p).into_string(),
            Err(_) => continue,
        };
        // SAFETY: ISpObjectToken derefs to ISpDataKey; default value holds the voice display name.
        let name = unsafe { token.GetStringValue(PCWSTR::null()) }
            .map(|p| CoTaskStr(p).into_string())
            .unwrap_or_else(|_| id.clone());
        let language = unsafe { token.OpenKey(w!("Attributes")) }
            .ok()
            .and_then(|attrs| {
                // SAFETY: reads Language attribute from voice Attributes subkey.
                unsafe { attrs.GetStringValue(w!("Language")) }
                    .ok()
                    .map(|p| lcid_hex_to_tag(&CoTaskStr(p).into_string()))
            })
            .unwrap_or_default();
        voices.push(SystemVoiceInfo { id, name, language });
    }
    voices.sort_by(|a, b| (&a.language, &a.name).cmp(&(&b.language, &b.name)));
    voices
}

fn find_sapi_voice_token(voice_id: &str) -> Option<ISpObjectToken> {
    // SAFETY: called on the STA worker thread after CoInitializeEx.
    let category: ISpObjectTokenCategory =
        unsafe { CoCreateInstance(&SpObjectTokenCategory, None, CLSCTX_ALL) }.ok()?;
    // SAFETY: read-only category bind.
    unsafe { category.SetId(SPCAT_VOICES, false) }.ok()?;
    // SAFETY: enumerates all SAPI5 voices to match by token ID or display name.
    let tokens = unsafe { category.EnumTokens(PCWSTR::null(), PCWSTR::null()) }.ok()?;
    let mut count: u32 = 0;
    // SAFETY: valid out pointer.
    unsafe { tokens.GetCount(&mut count) }.ok()?;
    for _ in 0..count {
        let mut token: Option<ISpObjectToken> = None;
        let mut fetched: u32 = 0;
        // SAFETY: fetches one token.
        if unsafe { tokens.Next(1, &mut token, Some(&mut fetched)) }.is_err() || fetched == 0 {
            break;
        }
        let Some(token) = token else { continue };
        let id = unsafe { token.GetId() }
            .map(|p| CoTaskStr(p).into_string())
            .unwrap_or_default();
        if id.eq_ignore_ascii_case(voice_id) {
            return Some(token);
        }
        let name = unsafe { token.GetStringValue(PCWSTR::null()) }
            .map(|p| CoTaskStr(p).into_string())
            .unwrap_or_default();
        if name.eq_ignore_ascii_case(voice_id) {
            return Some(token);
        }
    }
    None
}

// ------------------------------------------------------------------ SAPI5 ISpVoice engine

enum SapiCommand {
    Speak { generation: u64, text: String },
    Purge,
    Shutdown,
}

struct SapiShared {
    generation: AtomicU64,
    queue: Mutex<VecDeque<SapiCommand>>,
    condvar: Condvar,
}

/// On-device Windows SAPI5 `ISpVoice` engine.
pub struct SapiSystemSpeech {
    shared: Arc<SapiShared>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl SapiSystemSpeech {
    pub fn new(voice_id: Option<&str>, rate: f64) -> Self {
        let shared = Arc::new(SapiShared {
            generation: AtomicU64::new(0),
            queue: Mutex::new(VecDeque::new()),
            condvar: Condvar::new(),
        });
        let worker_shared = Arc::clone(&shared);
        let voice_owned = voice_id.map(str::to_string);
        let rate_adjust = sapi_rate(rate);
        let handle = std::thread::Builder::new()
            .name("freefall-sapi-tts".into())
            .spawn(move || sapi_worker(worker_shared, voice_owned, rate_adjust))
            .ok();
        Self {
            shared,
            worker: Mutex::new(handle),
        }
    }
}

impl SpeechEngine for SapiSystemSpeech {
    fn name(&self) -> &'static str {
        "system"
    }

    fn speak(&self, text: &str) {
        let Some(trimmed) = normalize_utterance(text) else {
            return;
        };
        let generation = self.shared.generation.load(Ordering::Acquire);
        let mut q = self.shared.queue.lock().unwrap_or_else(|e| e.into_inner());
        q.push_back(SapiCommand::Speak {
            generation,
            text: trimmed,
        });
        self.shared.condvar.notify_all();
    }

    fn stop(&self) {
        self.shared.generation.fetch_add(1, Ordering::AcqRel);
        let mut q = self.shared.queue.lock().unwrap_or_else(|e| e.into_inner());
        q.clear();
        q.push_front(SapiCommand::Purge);
        self.shared.condvar.notify_all();
    }
}

impl Drop for SapiSystemSpeech {
    fn drop(&mut self) {
        self.shared.generation.fetch_add(1, Ordering::AcqRel);
        {
            let mut q = self.shared.queue.lock().unwrap_or_else(|e| e.into_inner());
            q.clear();
            q.push_back(SapiCommand::Purge);
            q.push_back(SapiCommand::Shutdown);
            self.shared.condvar.notify_all();
        }
        if let Some(handle) = self.worker.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = handle.join();
        }
    }
}

fn sapi_worker(shared: Arc<SapiShared>, voice_id: Option<String>, rate_adjust: i32) {
    let _com = StaComGuard::init();
    // SAFETY: STA COM initialized; SpVoice lives strictly on this worker thread.
    let Ok(voice) = (unsafe { CoCreateInstance::<_, ISpVoice>(&SpVoice, None, CLSCTX_ALL) }) else {
        return;
    };
    if let Some(id) = voice_id.as_deref()
        && let Some(token) = find_sapi_voice_token(id)
    {
        // SAFETY: valid voice token from SPCAT_VOICES.
        let _ = unsafe { voice.SetVoice(&token) };
    }
    // SAFETY: rate_adjust is clamped to SAPI5's valid -10..=10 range.
    let _ = unsafe { voice.SetRate(rate_adjust) };

    let speak_flags = (SPF_ASYNC.0 | SPF_IS_NOT_XML.0) as u32;
    let purge_flags = (SPF_ASYNC.0 | SPF_PURGEBEFORESPEAK.0) as u32;

    loop {
        let cmd = {
            let mut q = shared.queue.lock().unwrap_or_else(|e| e.into_inner());
            while q.is_empty() {
                q = shared.condvar.wait(q).unwrap_or_else(|e| e.into_inner());
            }
            q.pop_front().expect("queue non-empty")
        };
        match cmd {
            SapiCommand::Speak { generation, text } => {
                if shared.generation.load(Ordering::Acquire) != generation {
                    continue;
                }
                let wide = wide_null(&text);
                // SAFETY: NUL-terminated UTF-16 string; SPF_ASYNC returns immediately
                // and SPF_IS_NOT_XML disables SAPI XML/SSML parsing of untrusted text.
                let _ = unsafe { voice.Speak(PCWSTR(wide.as_ptr()), speak_flags, None) };
            }
            SapiCommand::Purge => {
                // SAFETY: NULL text + SPF_PURGEBEFORESPEAK immediately stops speech and
                // discards every queued utterance in SAPI5.
                let _ = unsafe { voice.Speak(PCWSTR::null(), purge_flags, None) };
            }
            SapiCommand::Shutdown => {
                // SAFETY: purge before releasing ISpVoice.
                let _ = unsafe { voice.Speak(PCWSTR::null(), purge_flags, None) };
                break;
            }
        }
    }
}

// ------------------------------------------------------------------ WinHTTP streaming OpenAI TTS

type HInternet = *mut c_void;

const WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY: u32 = 4;
const WINHTTP_ACCESS_TYPE_DEFAULT_PROXY: u32 = 0;
const INTERNET_DEFAULT_HTTPS_PORT: u16 = 443;
const WINHTTP_FLAG_SECURE: u32 = 0x0080_0000;
const WINHTTP_QUERY_STATUS_CODE: u32 = 19;
const WINHTTP_QUERY_FLAG_NUMBER: u32 = 0x2000_0000;
const WINHTTP_ADDREQ_FLAG_ADD: u32 = 0x2000_0000;
const WINHTTP_ADDREQ_FLAG_REPLACE: u32 = 0x8000_0000;
const WINHTTP_OPTION_REDIRECT_POLICY: u32 = 88;
const WINHTTP_OPTION_REDIRECT_POLICY_NEVER: u32 = 0;

type FnWinHttpOpen = unsafe extern "system" fn(*const u16, u32, *const u16, *const u16, u32) -> HInternet;
type FnWinHttpConnect = unsafe extern "system" fn(HInternet, *const u16, u16, u32) -> HInternet;
type FnWinHttpOpenRequest = unsafe extern "system" fn(
    HInternet,
    *const u16,
    *const u16,
    *const u16,
    *const u16,
    *const *const u16,
    u32,
) -> HInternet;
type FnWinHttpSetTimeouts = unsafe extern "system" fn(HInternet, i32, i32, i32, i32) -> i32;
type FnWinHttpSetOption = unsafe extern "system" fn(HInternet, u32, *const c_void, u32) -> i32;
type FnWinHttpAddRequestHeaders = unsafe extern "system" fn(HInternet, *const u16, u32, u32) -> i32;
type FnWinHttpSendRequest =
    unsafe extern "system" fn(HInternet, *const u16, u32, *const c_void, u32, u32, usize) -> i32;
type FnWinHttpReceiveResponse = unsafe extern "system" fn(HInternet, *mut c_void) -> i32;
type FnWinHttpQueryHeaders =
    unsafe extern "system" fn(HInternet, u32, *const u16, *mut c_void, *mut u32, *mut u32) -> i32;
type FnWinHttpReadData = unsafe extern "system" fn(HInternet, *mut c_void, u32, *mut u32) -> i32;
type FnWinHttpCloseHandle = unsafe extern "system" fn(HInternet) -> i32;

struct WinHttpApi {
    module: HMODULE,
    open: FnWinHttpOpen,
    connect: FnWinHttpConnect,
    open_request: FnWinHttpOpenRequest,
    set_timeouts: FnWinHttpSetTimeouts,
    set_option: FnWinHttpSetOption,
    add_headers: FnWinHttpAddRequestHeaders,
    send_request: FnWinHttpSendRequest,
    receive_response: FnWinHttpReceiveResponse,
    query_headers: FnWinHttpQueryHeaders,
    read_data: FnWinHttpReadData,
    close_handle: FnWinHttpCloseHandle,
}

// SAFETY: `HMODULE` and function pointers resolved from System32 `winhttp.dll`
// are immutable process-wide symbols safe to share across threads while `Arc<WinHttpApi>` lives.
unsafe impl Send for WinHttpApi {}
// SAFETY: all resolved WinHTTP entry points are thread-safe Win32 exports.
unsafe impl Sync for WinHttpApi {}

impl WinHttpApi {
    fn load() -> Result<Arc<Self>, TtsFetchError> {
        // SAFETY: restricts DLL search strictly to System32 to prevent DLL hijacking.
        let module = unsafe { LoadLibraryExW(w!("winhttp.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }
            .map_err(|_| TtsFetchError::Network("winhttp.dll unavailable".into()))?;
        let resolve = |name: PCSTR| -> Result<*const c_void, TtsFetchError> {
            // SAFETY: `module` is a live handle to System32 winhttp.dll.
            let proc = unsafe { GetProcAddress(module, name) };
            proc.map(|f| f as *const c_void)
                .ok_or_else(|| TtsFetchError::Network("winhttp symbol missing".into()))
        };
        let loaded = (|| -> Result<Self, TtsFetchError> {
            // SAFETY: each symbol is resolved from System32 winhttp.dll with its documented Win32 ABI.
            unsafe {
                Ok(Self {
                    module,
                    open: std::mem::transmute::<*const c_void, FnWinHttpOpen>(resolve(s!("WinHttpOpen"))?),
                    connect: std::mem::transmute::<*const c_void, FnWinHttpConnect>(resolve(s!("WinHttpConnect"))?),
                    open_request: std::mem::transmute::<*const c_void, FnWinHttpOpenRequest>(resolve(s!(
                        "WinHttpOpenRequest"
                    ))?),
                    set_timeouts: std::mem::transmute::<*const c_void, FnWinHttpSetTimeouts>(resolve(s!(
                        "WinHttpSetTimeouts"
                    ))?),
                    set_option: std::mem::transmute::<*const c_void, FnWinHttpSetOption>(resolve(s!(
                        "WinHttpSetOption"
                    ))?),
                    add_headers: std::mem::transmute::<*const c_void, FnWinHttpAddRequestHeaders>(resolve(s!(
                        "WinHttpAddRequestHeaders"
                    ))?),
                    send_request: std::mem::transmute::<*const c_void, FnWinHttpSendRequest>(resolve(s!(
                        "WinHttpSendRequest"
                    ))?),
                    receive_response: std::mem::transmute::<*const c_void, FnWinHttpReceiveResponse>(resolve(s!(
                        "WinHttpReceiveResponse"
                    ))?),
                    query_headers: std::mem::transmute::<*const c_void, FnWinHttpQueryHeaders>(resolve(s!(
                        "WinHttpQueryHeaders"
                    ))?),
                    read_data: std::mem::transmute::<*const c_void, FnWinHttpReadData>(resolve(s!("WinHttpReadData"))?),
                    close_handle: std::mem::transmute::<*const c_void, FnWinHttpCloseHandle>(resolve(s!(
                        "WinHttpCloseHandle"
                    ))?),
                })
            }
        })();
        match loaded {
            Ok(api) => Ok(Arc::new(api)),
            Err(err) => {
                // SAFETY: release module on partial lookup failure.
                unsafe {
                    let _ = FreeLibrary(module);
                }
                Err(err)
            }
        }
    }
}

impl Drop for WinHttpApi {
    fn drop(&mut self) {
        // SAFETY: balances LoadLibraryExW.
        unsafe {
            let _ = FreeLibrary(self.module);
        }
    }
}

struct InternetHandle {
    api: Arc<WinHttpApi>,
    raw: HInternet,
}

impl Drop for InternetHandle {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: valid HINTERNET handle owned by this guard.
            unsafe {
                (self.api.close_handle)(self.raw);
            }
        }
    }
}

/// Shared HINTERNET wrapper guaranteeing `WinHttpCloseHandle` is called
/// **exactly once**, whether aborted cross-thread by [`CancelToken`] or closed
/// on normal exit / `Drop`.
struct AbortableRequestHandle {
    api: Arc<WinHttpApi>,
    raw: Mutex<Option<usize>>,
}

impl AbortableRequestHandle {
    fn new(api: Arc<WinHttpApi>, raw: HInternet) -> Arc<Self> {
        Arc::new(Self {
            api,
            raw: Mutex::new(Some(raw as usize)),
        })
    }

    fn close(&self) {
        let handle = self.raw.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(addr) = handle
            && addr != 0
        {
            // SAFETY: `addr` was a live HINTERNET taken exclusively under the mutex;
            // `Arc<WinHttpApi>` keeps `winhttp.dll` loaded for this call.
            unsafe {
                (self.api.close_handle)(addr as HInternet);
            }
        }
    }
}

impl Drop for AbortableRequestHandle {
    fn drop(&mut self) {
        self.close();
    }
}

/// Ensures [`AbortableRequestHandle::close`] runs when `stream()` exits even if
/// an `Arc` clone is still registered on `CancelToken`.
struct RequestScopeGuard(Arc<AbortableRequestHandle>);

impl Drop for RequestScopeGuard {
    fn drop(&mut self) {
        self.0.close();
    }
}

/// Windows HTTPS streaming transport for OpenAI TTS backed by System32 `winhttp.dll`.
#[derive(Debug, Default, Clone, Copy)]
pub struct WinHttpTtsTransport;

impl OpenAiTtsTransport for WinHttpTtsTransport {
    fn stream(
        &self,
        request: &OpenAiTtsRequest,
        cancel: &Arc<CancelToken>,
        on_bytes: &mut dyn FnMut(&[u8]) -> bool,
    ) -> Result<(), TtsFetchError> {
        if cancel.is_cancelled() {
            return Err(TtsFetchError::Cancelled);
        }
        let api = WinHttpApi::load()?;
        let ua = wide_null("Freefall-Windows/0.3");
        // SAFETY: WinHttpOpen with automatic proxy (fallback to default proxy on older builds).
        let mut session_raw = unsafe {
            (api.open)(
                ua.as_ptr(),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                std::ptr::null(),
                std::ptr::null(),
                0,
            )
        };
        if session_raw.is_null() {
            // SAFETY: retry with WINHTTP_ACCESS_TYPE_DEFAULT_PROXY.
            session_raw = unsafe {
                (api.open)(
                    ua.as_ptr(),
                    WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                )
            };
        }
        if session_raw.is_null() {
            return Err(TtsFetchError::Network("WinHttpOpen failed".into()));
        }
        let session = InternetHandle {
            api: Arc::clone(&api),
            raw: session_raw,
        };

        let timeout_ms = (request.timeout_secs.min(60) * 1000) as i32;
        // SAFETY: sets resolve/connect/send/receive timeouts on session handle.
        let _ = unsafe { (api.set_timeouts)(session.raw, timeout_ms, timeout_ms, timeout_ms, timeout_ms) };

        let host = wide_null("api.openai.com");
        // SAFETY: opens connection handle for api.openai.com:443.
        let conn_raw = unsafe { (api.connect)(session.raw, host.as_ptr(), INTERNET_DEFAULT_HTTPS_PORT, 0) };
        if conn_raw.is_null() {
            return Err(TtsFetchError::Network("WinHttpConnect failed".into()));
        }
        let conn = InternetHandle {
            api: Arc::clone(&api),
            raw: conn_raw,
        };

        let verb = wide_null("POST");
        let path = wide_null("/v1/audio/speech");
        // SAFETY: opens HTTPS request handle.
        let req_raw = unsafe {
            (api.open_request)(
                conn.raw,
                verb.as_ptr(),
                path.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                WINHTTP_FLAG_SECURE,
            )
        };
        if req_raw.is_null() {
            return Err(TtsFetchError::Network("WinHttpOpenRequest failed".into()));
        }
        let abort_handle = AbortableRequestHandle::new(Arc::clone(&api), req_raw);
        let _req_guard = RequestScopeGuard(Arc::clone(&abort_handle));
        let abort_for_cancel = Arc::clone(&abort_handle);
        cancel.on_cancel(move || abort_for_cancel.close());

        if cancel.is_cancelled() {
            return Err(TtsFetchError::Cancelled);
        }

        // Disable automatic redirects so `Authorization: Bearer <OPENAI_API_KEY>`
        // can never be forwarded on a 3xx redirect.
        let redirect_policy = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
        // SAFETY: sets DWORD redirect policy on the live request handle.
        let policy_ok = unsafe {
            (api.set_option)(
                req_raw,
                WINHTTP_OPTION_REDIRECT_POLICY,
                (&redirect_policy as *const u32).cast::<c_void>(),
                std::mem::size_of::<u32>() as u32,
            )
        };
        if policy_ok == 0 {
            return if cancel.is_cancelled() {
                Err(TtsFetchError::Cancelled)
            } else {
                Err(TtsFetchError::Network("WinHttpSetOption redirect policy failed".into()))
            };
        }

        let headers = wide_null(&format!(
            "Authorization: {}\r\nContent-Type: application/json\r\n",
            request.authorization_header()
        ));
        // SAFETY: adds Authorization and Content-Type headers.
        let ok = unsafe {
            (api.add_headers)(
                req_raw,
                headers.as_ptr(),
                u32::MAX,
                WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
            )
        };
        if ok == 0 {
            return if cancel.is_cancelled() {
                Err(TtsFetchError::Cancelled)
            } else {
                Err(TtsFetchError::Network("WinHttpAddRequestHeaders failed".into()))
            };
        }

        if cancel.is_cancelled() {
            return Err(TtsFetchError::Cancelled);
        }

        let body = request.body_json.as_bytes();
        let body_len = u32::try_from(body.len()).map_err(|_| TtsFetchError::Network("request too large".into()))?;
        // SAFETY: sends JSON body over HTTPS; closing `req_raw` via `cancel` aborts immediately.
        let sent = unsafe {
            (api.send_request)(
                req_raw,
                std::ptr::null(),
                0,
                body.as_ptr().cast::<c_void>(),
                body_len,
                body_len,
                0,
            )
        };
        if sent == 0 {
            return if cancel.is_cancelled() {
                Err(TtsFetchError::Cancelled)
            } else {
                Err(TtsFetchError::Network("request send failed".into()))
            };
        }

        // SAFETY: waits for HTTP response headers; aborts immediately if `cancel` closes `req_raw`.
        if unsafe { (api.receive_response)(req_raw, std::ptr::null_mut()) } == 0 {
            return if cancel.is_cancelled() {
                Err(TtsFetchError::Cancelled)
            } else {
                Err(TtsFetchError::Network("response receive failed".into()))
            };
        }

        let mut status: u32 = 0;
        let mut status_size: u32 = std::mem::size_of::<u32>() as u32;
        // SAFETY: queries numeric HTTP status code.
        let got_status = unsafe {
            (api.query_headers)(
                req_raw,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                std::ptr::null(),
                (&mut status as *mut u32).cast::<c_void>(),
                &mut status_size,
                std::ptr::null_mut(),
            )
        };
        if got_status == 0 {
            return if cancel.is_cancelled() {
                Err(TtsFetchError::Cancelled)
            } else {
                Err(TtsFetchError::Network("status read failed".into()))
            };
        }
        if !(200..300).contains(&status) {
            return Err(TtsFetchError::Status(status as u16));
        }

        let mut buf = [0u8; 4_800];
        loop {
            if cancel.is_cancelled() {
                return Err(TtsFetchError::Cancelled);
            }
            let mut read_bytes: u32 = 0;
            // SAFETY: reads up to 4800 bytes into `buf`; aborts immediately if `cancel` closes `req_raw`.
            let ok = unsafe {
                (api.read_data)(
                    req_raw,
                    buf.as_mut_ptr().cast::<c_void>(),
                    buf.len() as u32,
                    &mut read_bytes,
                )
            };
            if ok == 0 {
                return if cancel.is_cancelled() {
                    Err(TtsFetchError::Cancelled)
                } else {
                    Err(TtsFetchError::Network("stream read failed".into()))
                };
            }
            if read_bytes == 0 {
                break;
            }
            if !on_bytes(&buf[..read_bytes as usize]) {
                return Err(TtsFetchError::Cancelled);
            }
        }
        Ok(())
    }
}
