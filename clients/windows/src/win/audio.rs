//! Windows audio backends: WASAPI / `waveIn` microphone enumeration,
//! PTT/Live-only WASAPI microphone capture, and WASAPI 24 kHz mono PCM16
//! [`VoicePlayer`] with instant barge-in flush.
//!
//! **Privacy invariant:** [`WinAudioInputs::input_devices`] enumerates active
//! capture endpoints and reads registry metadata / `waveInGetDevCapsW` ONLY;
//! it NEVER activates `IAudioClient` or calls `waveInOpen`, so listing
//! microphones never triggers Windows's microphone privacy indicator.
//! [`WasapiMicStreamer`] activates `IAudioClient` strictly inside `start()`
//! and stops/drops all COM audio interfaces immediately inside `stop()`.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;

use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, DEVICE_STATE_ACTIVE,
    IAudioCaptureClient, IAudioClient, IAudioRenderClient, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator,
    WAVE_FORMAT_PCM, WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVEINCAPSW, eCapture, eConsole, eRender, waveInGetDevCapsW,
    waveInGetNumDevs,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_READ, REG_SZ, REG_VALUE_TYPE, RegCloseKey, RegOpenKeyExW, RegQueryValueExW,
};
use windows::Win32::System::Threading::{CreateEventW, ResetEvent, SetEvent, WaitForMultipleObjects};
use windows::core::{GUID, PCWSTR, PWSTR};

use crate::audio::mic::{
    AudioInputDevice, AudioInputListing, ChunkCallback, LevelCallback, MicPipeline, MicrophoneStream, PcmSink,
    compose_endpoint_friendly_name,
};
use crate::audio::pcm::{AudioLevel, InputFormat, PcmChunker, TARGET_CHANNELS, TARGET_SAMPLE_RATE};

const WAVE_FORMAT_IEEE_FLOAT: u16 = 0x0003;
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;
/// `KSDATAFORMAT_SUBTYPE_PCM` (`00000001-0000-0010-8000-00aa00389b71`).
const SUBTYPE_PCM: GUID = GUID::from_u128(0x00000001_0000_0010_8000_00aa00389b71);
/// `KSDATAFORMAT_SUBTYPE_IEEE_FLOAT` (`00000003-0000-0010-8000-00aa00389b71`).
const SUBTYPE_IEEE_FLOAT: GUID = GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

/// 200 ms shared-mode buffer duration in 100-nanosecond REFERENCE_TIME units.
const CAPTURE_BUFFER_HNS: i64 = 2_000_000;
/// 100 ms shared-mode render buffer in 100-nanosecond REFERENCE_TIME units.
const RENDER_BUFFER_HNS: i64 = 1_000_000;
/// Cap queued playback audio (~10 s at 24 kHz mono PCM16) to bound memory.
const MAX_PLAYBACK_QUEUE_BYTES: usize = 24_000 * 2 * 10;

/// RAII guard for COM apartment initialization on a worker thread.
struct ComGuard(bool);

impl ComGuard {
    fn init_mta() -> Self {
        // SAFETY: initializes COM on the current thread; paired with CoUninitialize on drop.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        Self(hr.is_ok())
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: balances the successful CoInitializeEx on this thread.
            unsafe { CoUninitialize() };
        }
    }
}

/// RAII wrapper around an owned Win32 `HANDLE` (e.g. an event).
struct OwnedHandle(HANDLE);

// SAFETY: Win32 event handles can be signalled (`SetEvent`) from any thread.
unsafe impl Send for OwnedHandle {}
// SAFETY: `SetEvent` / `ResetEvent` on a valid kernel event handle are thread-safe.
unsafe impl Sync for OwnedHandle {}

impl OwnedHandle {
    fn new_event(manual_reset: bool) -> Result<Self, String> {
        // SAFETY: null security attributes and unnamed event; handle closed in Drop.
        let h = unsafe { CreateEventW(None, manual_reset, false, PCWSTR::null()) }
            .map_err(|e| format!("audio: CreateEventW failed: {e}"))?;
        Ok(Self(h))
    }

    fn raw(&self) -> HANDLE {
        self.0
    }

    fn signal(&self) {
        // SAFETY: `self.0` is a live kernel event handle owned by `Self`.
        let _ = unsafe { SetEvent(self.0) };
    }

    fn reset(&self) {
        // SAFETY: `self.0` is a live kernel event handle owned by `Self`.
        let _ = unsafe { ResetEvent(self.0) };
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // SAFETY: closed exactly once when OwnedHandle drops.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// RAII wrapper for COM-allocated memory freed via `CoTaskMemFree`.
struct CoTaskMem<T>(*mut T);

impl<T> Drop for CoTaskMem<T> {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: pointer came from a COM allocator (e.g. GetId / GetMixFormat).
            unsafe { CoTaskMemFree(Some(self.0.cast::<c_void>())) };
        }
    }
}

fn wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn pwstr_to_string(ptr: PWSTR) -> String {
    if ptr.0.is_null() {
        return String::new();
    }
    // SAFETY: COM returns a NUL-terminated UTF-16 string.
    let len = unsafe {
        let mut n = 0usize;
        while *ptr.0.add(n) != 0 {
            n += 1;
        }
        n
    };
    // SAFETY: `len` UTF-16 code units precede the NUL terminator.
    let slice = unsafe { std::slice::from_raw_parts(ptr.0, len) };
    String::from_utf16_lossy(slice)
}

// ------------------------------------------------------------------ Enumeration (NEVER opens mic)

/// Windows microphone enumerator using WASAPI `IMMDeviceEnumerator` + registry
/// friendly names (falling back to `waveInGetDevCapsW`).
///
/// Never calls `IMMDevice::Activate` or `waveInOpen`.
#[derive(Debug, Default, Clone, Copy)]
pub struct WinAudioInputs;

impl AudioInputListing for WinAudioInputs {
    fn input_devices(&self) -> Vec<AudioInputDevice> {
        let wasapi = enumerate_wasapi_inputs();
        if !wasapi.is_empty() {
            return wasapi;
        }
        enumerate_wavein_inputs()
    }
}

fn enumerate_wasapi_inputs() -> Vec<AudioInputDevice> {
    let _com = ComGuard::init_mta();
    // SAFETY: COM is initialized on this thread.
    let enumerator: IMMDeviceEnumerator = match unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) } {
        Ok(e) => e,
        Err(_) => return Vec::new(),
    };
    // SAFETY: enumerating active capture endpoints never opens a capture stream.
    let collection = match unsafe { enumerator.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE) } {
        Ok(c) => c,
        Err(_) => return Vec::new(),
    };
    // SAFETY: valid IMMDeviceCollection.
    let count = unsafe { collection.GetCount() }.unwrap_or(0);
    let wavein_names = enumerate_wavein_inputs();

    let mut out = Vec::with_capacity(count as usize);
    for idx in 0..count {
        // SAFETY: `idx < count`.
        let Ok(dev) = (unsafe { collection.Item(idx) }) else {
            continue;
        };
        // SAFETY: GetId returns a CoTaskMem-allocated PWSTR; freed via CoTaskMem guard.
        let Ok(id_ptr) = (unsafe { dev.GetId() }) else {
            continue;
        };
        let _id_guard = CoTaskMem(id_ptr.0);
        let uid = pwstr_to_string(id_ptr);
        if uid.is_empty() {
            continue;
        }
        let name = read_endpoint_friendly_name(&uid)
            .or_else(|| wavein_names.get(idx as usize).map(|d| d.name.clone()))
            .unwrap_or_else(|| uid.clone());
        out.push(AudioInputDevice::new(idx, uid, name));
    }
    out
}

/// Fallback enumeration using Win32 `waveInGetNumDevs` + `waveInGetDevCapsW`.
/// Never calls `waveInOpen`.
pub fn enumerate_wavein_inputs() -> Vec<AudioInputDevice> {
    // SAFETY: pure query of multimedia capture device count.
    let count = unsafe { waveInGetNumDevs() };
    let mut out = Vec::with_capacity(count as usize);
    for idx in 0..count {
        let mut caps = WAVEINCAPSW::default();
        // SAFETY: valid mutable WAVEINCAPSW buffer of exact size.
        let rc = unsafe { waveInGetDevCapsW(idx as usize, &mut caps, std::mem::size_of::<WAVEINCAPSW>() as u32) };
        if rc != 0 {
            continue;
        }
        let pname = caps.szPname;
        let nul = pname.iter().position(|&c| c == 0).unwrap_or(pname.len());
        let name = String::from_utf16_lossy(&pname[..nul]).trim().to_string();
        if !name.is_empty() {
            out.push(AudioInputDevice::new(idx, format!("wavein:{idx}"), name));
        }
    }
    out
}

/// Read the untruncated friendly name of a WASAPI capture endpoint from the
/// Windows MMDevices registry store without activating the device.
fn read_endpoint_friendly_name(endpoint_id: &str) -> Option<String> {
    // Endpoint IDs have the form `{0.0.1.00000000}.{guid}`; the registry key uses `{guid}`.
    let guid_part = endpoint_id.rsplit_once('.').map_or(endpoint_id, |(_, g)| g);
    let subkey =
        format!("SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\MMDevices\\Audio\\Capture\\{guid_part}\\Properties");
    // PKEY_Device_FriendlyName          = {a45c254e-df1c-4efd-8020-67d146a850e0},14
    // PKEY_Device_DeviceDesc            = {a45c254e-df1c-4efd-8020-67d146a850e0},2
    // PKEY_DeviceInterface_FriendlyName = {b3f8fa53-0004-438e-9003-51a46e139bfc},6
    let friendly = read_reg_sz(HKEY_LOCAL_MACHINE, &subkey, "{a45c254e-df1c-4efd-8020-67d146a850e0},14");
    if friendly.is_some() {
        return friendly;
    }
    let desc = read_reg_sz(HKEY_LOCAL_MACHINE, &subkey, "{a45c254e-df1c-4efd-8020-67d146a850e0},2");
    let iface = read_reg_sz(HKEY_LOCAL_MACHINE, &subkey, "{b3f8fa53-0004-438e-9003-51a46e139bfc},6");
    compose_endpoint_friendly_name(None, desc.as_deref(), iface.as_deref())
}

fn read_reg_sz(root: HKEY, subkey: &str, value_name: &str) -> Option<String> {
    let subkey_w = wide_null(subkey);
    let value_w = wide_null(value_name);
    let mut key = HKEY::default();
    // SAFETY: read-only registry open; key closed before returning.
    let rc = unsafe { RegOpenKeyExW(root, PCWSTR(subkey_w.as_ptr()), None, KEY_READ, &mut key) };
    if rc != ERROR_SUCCESS {
        return None;
    }
    let result = (|| {
        let mut kind = REG_VALUE_TYPE::default();
        let mut byte_len: u32 = 0;
        // SAFETY: query required byte length.
        let rc = unsafe {
            RegQueryValueExW(
                key,
                PCWSTR(value_w.as_ptr()),
                None,
                Some(&mut kind),
                None,
                Some(&mut byte_len),
            )
        };
        if rc != ERROR_SUCCESS || kind != REG_SZ || byte_len < 2 {
            return None;
        }
        let mut buf = vec![0u8; byte_len as usize];
        // SAFETY: `buf` holds `byte_len` bytes for the REG_SZ value.
        let rc = unsafe {
            RegQueryValueExW(
                key,
                PCWSTR(value_w.as_ptr()),
                None,
                Some(&mut kind),
                Some(buf.as_mut_ptr()),
                Some(&mut byte_len),
            )
        };
        if rc != ERROR_SUCCESS || kind != REG_SZ {
            return None;
        }
        let words: Vec<u16> = buf[..byte_len as usize]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let nul = words.iter().position(|&c| c == 0).unwrap_or(words.len());
        let text = String::from_utf16_lossy(&words[..nul]).trim().to_string();
        (!text.is_empty()).then_some(text)
    })();
    // SAFETY: closes the key opened above.
    unsafe {
        let _ = RegCloseKey(key);
    }
    result
}

// ------------------------------------------------------------------ WASAPI Capture (PTT / Live only)

struct CaptureSession {
    stop_flag: Arc<AtomicBool>,
    stop_event: Arc<OwnedHandle>,
    thread: Option<JoinHandle<()>>,
}

/// Real Windows WASAPI shared-mode microphone streamer.
///
/// Opens the capture endpoint ONLY when [`MicrophoneStream::start`] is called
/// and closes/drops the WASAPI client immediately inside [`MicrophoneStream::stop`]
/// (and `Drop`) so the Windows microphone privacy icon turns off right away.
pub struct WasapiMicStreamer {
    device_uid: Option<String>,
    on_chunk: Option<ChunkCallback>,
    on_level: Option<LevelCallback>,
    session: Option<CaptureSession>,
}

impl Default for WasapiMicStreamer {
    fn default() -> Self {
        Self::new()
    }
}

impl WasapiMicStreamer {
    pub fn new() -> Self {
        Self {
            device_uid: None,
            on_chunk: None,
            on_level: None,
            session: None,
        }
    }
}

impl MicrophoneStream for WasapiMicStreamer {
    fn set_device_uid(&mut self, uid: Option<String>) {
        self.device_uid = uid;
    }

    fn set_callbacks(&mut self, on_chunk: Option<ChunkCallback>, on_level: Option<LevelCallback>) {
        self.on_chunk = on_chunk;
        self.on_level = on_level;
    }

    fn start(&mut self) -> Result<(), String> {
        if self.session.is_some() {
            return Ok(());
        }
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_event = Arc::new(OwnedHandle::new_event(true)?);
        let (tx, rx) = mpsc::sync_channel::<Result<(), String>>(1);

        let uid = self.device_uid.clone();
        let on_chunk = self.on_chunk.clone();
        let on_level = self.on_level.clone();
        let flag_t = Arc::clone(&stop_flag);
        let event_t = Arc::clone(&stop_event);

        let thread = std::thread::Builder::new()
            .name("freefall-wasapi-mic".into())
            .spawn(move || {
                capture_thread(uid, on_chunk, on_level, flag_t, event_t, tx);
            })
            .map_err(|e| format!("audio: cannot spawn capture thread: {e}"))?;

        match rx.recv() {
            Ok(Ok(())) => {
                self.session = Some(CaptureSession {
                    stop_flag,
                    stop_event,
                    thread: Some(thread),
                });
                Ok(())
            }
            Ok(Err(err)) => {
                let _ = thread.join();
                Err(err)
            }
            Err(_) => {
                let _ = thread.join();
                Err("audio: microphone thread exited during startup".into())
            }
        }
    }

    fn stop(&mut self) {
        if let Some(mut sess) = self.session.take() {
            sess.stop_flag.store(true, Ordering::Release);
            sess.stop_event.signal();
            if let Some(handle) = sess.thread.take() {
                let _ = handle.join();
            }
        }
    }

    fn is_running(&self) -> bool {
        self.session.is_some()
    }
}

impl Drop for WasapiMicStreamer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn parse_wave_format(ptr: *const WAVEFORMATEX) -> Result<InputFormat, String> {
    if ptr.is_null() {
        return Err("audio: WASAPI returned null mix format".into());
    }
    // SAFETY: `ptr` points to a valid WAVEFORMATEX (or WAVEFORMATEXTENSIBLE) returned by GetMixFormat.
    let base = unsafe { std::ptr::read_unaligned(ptr) };
    let tag = base.wFormatTag;
    let channels = base.nChannels;
    let rate = base.nSamplesPerSec;
    let bits = base.wBitsPerSample;

    if tag == WAVE_FORMAT_EXTENSIBLE && base.cbSize >= 22 {
        // SAFETY: WAVEFORMATEXTENSIBLE starts with WAVEFORMATEX and cbSize >= 22 guarantees full struct.
        let ext = unsafe { std::ptr::read_unaligned(ptr.cast::<WAVEFORMATEXTENSIBLE>()) };
        let mask = ext.dwChannelMask;
        let sub = ext.SubFormat;
        let is_float = if sub == SUBTYPE_IEEE_FLOAT {
            true
        } else if sub == SUBTYPE_PCM {
            false
        } else {
            return Err("audio: unsupported WASAPI extensible subformat".into());
        };
        InputFormat::from_wasapi(rate, channels, bits, is_float, Some(mask))
    } else if tag == WAVE_FORMAT_IEEE_FLOAT {
        InputFormat::from_wasapi(rate, channels, bits, true, None)
    } else if tag == WAVE_FORMAT_PCM as u16 {
        InputFormat::from_wasapi(rate, channels, bits, false, None)
    } else {
        Err(format!("audio: unsupported WASAPI format tag {tag}"))
    }
}

fn open_capture_device(enumerator: &IMMDeviceEnumerator, uid: Option<&str>) -> Result<IMMDevice, String> {
    if let Some(id) = uid.filter(|s| !s.is_empty() && !s.starts_with("wavein:")) {
        let wide = wide_null(id);
        // SAFETY: valid NUL-terminated UTF-16 endpoint ID; falls back to default if vanished.
        if let Ok(dev) = unsafe { enumerator.GetDevice(PCWSTR(wide.as_ptr())) } {
            return Ok(dev);
        }
    }
    // SAFETY: requests the default console capture endpoint.
    unsafe { enumerator.GetDefaultAudioEndpoint(eCapture, eConsole) }
        .map_err(|e| format!("audio: default microphone unavailable: {e}"))
}

fn capture_thread(
    uid: Option<String>,
    on_chunk: Option<ChunkCallback>,
    on_level: Option<LevelCallback>,
    stop_flag: Arc<AtomicBool>,
    stop_event: Arc<OwnedHandle>,
    ready: mpsc::SyncSender<Result<(), String>>,
) {
    let _com = ComGuard::init_mta();
    let setup = (|| -> Result<(IAudioClient, IAudioCaptureClient, InputFormat, OwnedHandle), String> {
        // SAFETY: COM is initialized on this thread.
        let enumerator: IMMDeviceEnumerator = unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
            .map_err(|e| format!("audio: MMDeviceEnumerator failed: {e}"))?;
        let device = open_capture_device(&enumerator, uid.as_deref())?;
        // SAFETY: activates IAudioClient strictly during active PTT/Live capture.
        let client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None) }
            .map_err(|e| format!("audio: microphone activate failed: {e}"))?;
        // SAFETY: GetMixFormat returns a CoTaskMem-allocated WAVEFORMATEX.
        let mix_ptr = unsafe { client.GetMixFormat() }.map_err(|e| format!("audio: GetMixFormat failed: {e}"))?;
        let _mix_guard = CoTaskMem(mix_ptr);
        let input_format = parse_wave_format(mix_ptr)?;

        let audio_event = OwnedHandle::new_event(false)?;
        // SAFETY: shared-mode event-driven capture initialized with the device's own mix format.
        unsafe {
            client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
                CAPTURE_BUFFER_HNS,
                0,
                mix_ptr,
                None,
            )
        }
        .map_err(|e| format!("audio: WASAPI Initialize failed: {e}"))?;
        // SAFETY: valid event handle that outlives the audio client.
        unsafe { client.SetEventHandle(audio_event.raw()) }
            .map_err(|e| format!("audio: SetEventHandle failed: {e}"))?;
        // SAFETY: obtains capture service after Initialize.
        let capture: IAudioCaptureClient =
            unsafe { client.GetService() }.map_err(|e| format!("audio: IAudioCaptureClient failed: {e}"))?;
        // SAFETY: starts streaming microphone audio.
        unsafe { client.Start() }.map_err(|e| format!("audio: WASAPI Start failed: {e}"))?;
        Ok((client, capture, input_format, audio_event))
    })();

    let (client, capture, input_format, audio_event) = match setup {
        Ok(v) => {
            let _ = ready.send(Ok(()));
            v
        }
        Err(err) => {
            let _ = ready.send(Err(err));
            return;
        }
    };

    let mut pipeline = MicPipeline::new(PcmChunker::default());
    pipeline.set_callbacks(on_chunk, on_level);
    let handles = [audio_event.raw(), stop_event.raw()];
    let mut silence_scratch: Vec<u8> = Vec::new();

    while !stop_flag.load(Ordering::Acquire) {
        // SAFETY: both handles are valid owned kernel events.
        let wait = unsafe { WaitForMultipleObjects(&handles, false, 100) };
        if stop_flag.load(Ordering::Acquire) || wait.0 == WAIT_OBJECT_0.0 + 1 {
            break;
        }
        loop {
            // SAFETY: valid capture client while started.
            let packet_frames = match unsafe { capture.GetNextPacketSize() } {
                Ok(n) if n > 0 => n,
                _ => break,
            };
            let mut data_ptr: *mut u8 = std::ptr::null_mut();
            let mut num_frames: u32 = 0;
            let mut flags: u32 = 0;
            // SAFETY: out pointers are valid; buffer is released unconditionally below.
            if unsafe { capture.GetBuffer(&mut data_ptr, &mut num_frames, &mut flags, None, None) }.is_err() {
                break;
            }
            let frames = num_frames.min(packet_frames) as usize;
            let byte_len = frames * input_format.frame_bytes();
            let is_silent = (flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)) != 0 || data_ptr.is_null();
            if is_silent {
                if silence_scratch.len() < byte_len {
                    silence_scratch.resize(byte_len, 0);
                }
                let _ = pipeline.handle_bytes(input_format, &silence_scratch[..byte_len]);
            } else if byte_len > 0 {
                // SAFETY: WASAPI guarantees `byte_len` readable bytes until ReleaseBuffer.
                let slice = unsafe { std::slice::from_raw_parts(data_ptr, byte_len) };
                let _ = pipeline.handle_bytes(input_format, slice);
            }
            // SAFETY: releases the exact frame count acquired by GetBuffer.
            let _ = unsafe { capture.ReleaseBuffer(num_frames) };
            if stop_flag.load(Ordering::Acquire) {
                break;
            }
        }
    }

    // Stop and drop WASAPI handles BEFORE flushing tail so Windows turns off
    // the microphone privacy indicator immediately.
    // SAFETY: valid active audio client.
    let _ = unsafe { client.Stop() };
    drop(capture);
    drop(client);
    pipeline.flush();
}

// ------------------------------------------------------------------ VoicePlayer (24 kHz mono PCM16 render)

struct PlaybackShared {
    queue: Mutex<VecDeque<u8>>,
    on_level: Mutex<Option<LevelCallback>>,
    flush_epoch: AtomicU64,
    stop_flag: AtomicBool,
    wake_event: OwnedHandle,
    flush_event: OwnedHandle,
    stop_event: OwnedHandle,
}

/// Plays 24 kHz mono little-endian PCM16 voice audio (Live agent `voice_out`
/// and streamed OpenAI TTS) via WASAPI `IAudioRenderClient`, with instant
/// hardware-buffer flush on barge-in, Esc, or Stop.
pub struct VoicePlayer {
    shared: Arc<PlaybackShared>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl VoicePlayer {
    pub fn new() -> Result<Self, String> {
        let shared = Arc::new(PlaybackShared {
            queue: Mutex::new(VecDeque::new()),
            on_level: Mutex::new(None),
            flush_epoch: AtomicU64::new(0),
            stop_flag: AtomicBool::new(false),
            wake_event: OwnedHandle::new_event(false)?,
            flush_event: OwnedHandle::new_event(false)?,
            stop_event: OwnedHandle::new_event(true)?,
        });
        Ok(Self {
            shared,
            thread: Mutex::new(None),
        })
    }

    /// Optional RMS dBFS meter callback invoked for each played PCM chunk.
    pub fn set_on_level(&self, cb: Option<LevelCallback>) {
        *self.shared.on_level.lock().unwrap_or_else(|e| e.into_inner()) = cb;
    }

    fn ensure_started(&self) {
        let mut guard = self.thread.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(handle) = guard.as_ref() {
            if !handle.is_finished() {
                return;
            }
            if let Some(done) = guard.take() {
                let _ = done.join();
            }
        }
        self.shared.stop_flag.store(false, Ordering::Release);
        self.shared.stop_event.reset();
        let shared = Arc::clone(&self.shared);
        if let Ok(handle) = std::thread::Builder::new()
            .name("freefall-wasapi-player".into())
            .spawn(move || render_thread(shared))
        {
            *guard = Some(handle);
        }
    }
}

impl PcmSink for VoicePlayer {
    fn play(&self, pcm_le_24k_mono: &[u8]) {
        let even_len = pcm_le_24k_mono.len() - (pcm_le_24k_mono.len() % 2);
        if even_len == 0 {
            return;
        }
        let slice = &pcm_le_24k_mono[..even_len];
        if let Some(cb) = self.shared.on_level.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            cb(AudioLevel::level_pcm_le(slice));
        }
        {
            let mut q = self.shared.queue.lock().unwrap_or_else(|e| e.into_inner());
            if q.len() + slice.len() > MAX_PLAYBACK_QUEUE_BYTES {
                let overflow = (q.len() + slice.len()) - MAX_PLAYBACK_QUEUE_BYTES;
                let drop_even = (overflow + 1) & !1;
                let to_drop = drop_even.min(q.len());
                q.drain(..to_drop);
            }
            q.extend(slice.iter().copied());
        }
        self.ensure_started();
        self.shared.wake_event.signal();
    }

    /// Barge-in / interrupt: immediately clears the pending queue and resets
    /// the WASAPI render buffer so playback silences at once.
    fn flush(&self) {
        self.shared.flush_epoch.fetch_add(1, Ordering::AcqRel);
        self.shared.queue.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.shared.flush_event.signal();
    }

    fn stop(&self) {
        self.shared.flush_epoch.fetch_add(1, Ordering::AcqRel);
        self.shared.queue.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.shared.stop_flag.store(true, Ordering::Release);
        self.shared.stop_event.signal();
        if let Some(handle) = self.thread.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = handle.join();
        }
    }
}

impl Drop for VoicePlayer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn render_thread(shared: Arc<PlaybackShared>) {
    let _com = ComGuard::init_mta();
    let setup = (|| -> Result<(IAudioClient, IAudioRenderClient, u32, OwnedHandle), String> {
        // SAFETY: COM initialized on this thread.
        let enumerator: IMMDeviceEnumerator = unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
            .map_err(|e| format!("player: MMDeviceEnumerator failed: {e}"))?;
        // SAFETY: opens default render endpoint for voice output.
        let device: IMMDevice = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }
            .map_err(|e| format!("player: default speaker unavailable: {e}"))?;
        // SAFETY: activates shared-mode WASAPI render client.
        let client: IAudioClient =
            unsafe { device.Activate(CLSCTX_ALL, None) }.map_err(|e| format!("player: activate failed: {e}"))?;
        let fmt = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: TARGET_CHANNELS,
            nSamplesPerSec: TARGET_SAMPLE_RATE,
            nAvgBytesPerSec: TARGET_SAMPLE_RATE * 2,
            nBlockAlign: 2,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        let audio_event = OwnedHandle::new_event(false)?;
        let flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
            | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY
            | AUDCLNT_STREAMFLAGS_EVENTCALLBACK;
        // SAFETY: valid 24 kHz mono PCM16 WAVEFORMATEX with AUTOCONVERTPCM.
        unsafe { client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, RENDER_BUFFER_HNS, 0, &fmt, None) }
            .map_err(|e| format!("player: Initialize failed: {e}"))?;
        // SAFETY: valid event handle.
        unsafe { client.SetEventHandle(audio_event.raw()) }
            .map_err(|e| format!("player: SetEventHandle failed: {e}"))?;
        // SAFETY: buffer size in frames after Initialize.
        let buffer_frames =
            unsafe { client.GetBufferSize() }.map_err(|e| format!("player: GetBufferSize failed: {e}"))?;
        // SAFETY: obtains IAudioRenderClient service.
        let render: IAudioRenderClient =
            unsafe { client.GetService() }.map_err(|e| format!("player: IAudioRenderClient failed: {e}"))?;
        // SAFETY: starts render stream.
        unsafe { client.Start() }.map_err(|e| format!("player: Start failed: {e}"))?;
        Ok((client, render, buffer_frames, audio_event))
    })();

    let (client, render, buffer_frames, audio_event) = match setup {
        Ok(v) => v,
        Err(_) => return,
    };

    let handles = [
        audio_event.raw(),
        shared.wake_event.raw(),
        shared.flush_event.raw(),
        shared.stop_event.raw(),
    ];
    let mut last_epoch = shared.flush_epoch.load(Ordering::Acquire);

    while !shared.stop_flag.load(Ordering::Acquire) {
        // SAFETY: all 4 handles are owned live kernel events.
        let wait = unsafe { WaitForMultipleObjects(&handles, false, 50) };
        if shared.stop_flag.load(Ordering::Acquire) || wait.0 == WAIT_OBJECT_0.0 + 3 {
            break;
        }
        let current_epoch = shared.flush_epoch.load(Ordering::Acquire);
        if current_epoch != last_epoch || wait.0 == WAIT_OBJECT_0.0 + 2 {
            last_epoch = current_epoch;
            // Instant barge-in / Stop hardware flush: Stop -> Reset -> Start.
            // If the output endpoint was invalidated, exit so the next `play()` re-opens it.
            // SAFETY: valid initialized audio client.
            let flush_ok = unsafe {
                client
                    .Stop()
                    .and_then(|()| client.Reset())
                    .and_then(|()| client.Start())
            };
            if flush_ok.is_err() {
                break;
            }
            continue;
        }

        // SAFETY: query frames currently queued in the WASAPI endpoint buffer.
        // Exit on device invalidation/error so `ensure_started()` re-opens default output.
        let Ok(padding) = (unsafe { client.GetCurrentPadding() }) else {
            break;
        };
        let available = buffer_frames.saturating_sub(padding) as usize;
        if available == 0 {
            continue;
        }

        let max_bytes = available * 2;
        let bytes: Vec<u8> = {
            let mut q = shared.queue.lock().unwrap_or_else(|e| e.into_inner());
            let take = (q.len().min(max_bytes)) & !1;
            if take == 0 {
                continue;
            }
            q.drain(..take).collect()
        };
        let frames_to_write = (bytes.len() / 2) as u32;
        if frames_to_write == 0 {
            continue;
        }
        // SAFETY: `frames_to_write <= available`; released immediately after copying.
        let Ok(dst) = (unsafe { render.GetBuffer(frames_to_write) }) else {
            break;
        };
        if !dst.is_null() {
            // SAFETY: `dst` has space for `frames_to_write * 2` bytes.
            unsafe {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len());
            }
        }
        // SAFETY: releases the exact frames acquired above.
        if unsafe { render.ReleaseBuffer(frames_to_write, 0) }.is_err() {
            break;
        }
    }

    // SAFETY: stop and reset render stream before dropping COM objects.
    unsafe {
        let _ = client.Stop();
        let _ = client.Reset();
    }
    drop(render);
    drop(client);
}
