//! Windows global hotkeys: `RegisterHotKey` + low-level keyboard hook
//! (`WH_KEYBOARD_LL`) hold-to-talk press/release state machine for `Talk`,
//! `Stop` (Esc twice + optional custom hotkey), and `Open Command Box`, plus
//! Windows IME / keyboard-layout clash probing (`GetKeyboardLayoutList`).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{ERROR_HOTKEY_ALREADY_REGISTERED, HINSTANCE, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyboardLayoutList, HKL, HOT_KEY_MODIFIERS, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, HC_ACTION, KBDLLHOOKSTRUCT, MSG, PostThreadMessageW,
    SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL, WM_HOTKEY, WM_KEYDOWN, WM_KEYUP, WM_QUIT,
    WM_SYSKEYDOWN, WM_SYSKEYUP,
};

use crate::hooks::{self, Pumped};
use crate::state::shortcuts::{
    HOTKEY_ID_OPEN, HOTKEY_ID_STOP, HOTKEY_ID_TALK_PROBE, HotkeyEvent, HotkeyStateMachine, Shortcut, WindowsInputProbe,
};

struct HookRuntime {
    generation: u64,
    machine: HotkeyStateMachine,
    tx: Sender<HotkeyEvent>,
    use_registered_open: bool,
    use_registered_stop: bool,
}

static RUNTIME: OnceLock<Mutex<Option<HookRuntime>>> = OnceLock::new();
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);
static CLOCK: OnceLock<Instant> = OnceLock::new();

fn now_secs() -> f64 {
    CLOCK.get_or_init(Instant::now).elapsed().as_secs_f64()
}

/// Probe Windows keyboard layouts, CJK IME presence, and whether `Ctrl+Space`
/// is already claimed by Windows or another app via `RegisterHotKey`.
pub fn probe_windows_input() -> WindowsInputProbe {
    // SAFETY: `GetKeyboardLayoutList(None)` returns the layout count; allocating a
    // matching `Vec<HKL>` and reading into it is safe.
    let (keyboard_layouts, has_cjk_ime) = unsafe {
        let count = GetKeyboardLayoutList(None);
        if count <= 0 {
            (0usize, false)
        } else {
            let mut list = vec![HKL::default(); count as usize];
            let filled = GetKeyboardLayoutList(Some(&mut list));
            let slice = &list[..filled.max(0) as usize];
            let has_cjk = slice.iter().any(|hkl| {
                let lang_id = (hkl.0 as usize & 0xFFFF) as u16;
                WindowsInputProbe::is_cjk_primary_lang(lang_id)
            });
            (slice.len(), has_cjk)
        }
    };

    let ctrl_space = Shortcut::default_talk();
    let ctrl_space_registered_by_os = !probe_hotkey_available(&ctrl_space);

    WindowsInputProbe {
        keyboard_layouts,
        has_cjk_ime,
        ctrl_space_registered_by_os,
    }
}

/// Test whether `shortcut` can be registered with `RegisterHotKey` on this thread,
/// immediately unregistering it if available.
pub fn probe_hotkey_available(shortcut: &Shortcut) -> bool {
    let mods = HOT_KEY_MODIFIERS(shortcut.win32_modifiers() | MOD_NOREPEAT.0);
    // SAFETY: registers and immediately unregisters a thread hotkey on the calling thread.
    unsafe {
        match RegisterHotKey(None, HOTKEY_ID_TALK_PROBE, mods, shortcut.vk as u32) {
            Ok(()) => {
                let _ = UnregisterHotKey(None, HOTKEY_ID_TALK_PROBE);
                true
            }
            Err(e) if e.code() == ERROR_HOTKEY_ALREADY_REGISTERED.to_hresult() => false,
            Err(_) => false,
        }
    }
}

/// Result of registering global hotkeys on startup or after Settings changes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HotkeyRegistrationReport {
    pub talk_registered: bool,
    pub open_registered: bool,
    pub stop_registered: bool,
    pub talk_problem: Option<String>,
    pub open_problem: Option<String>,
    pub stop_problem: Option<String>,
}

unsafe extern "system" fn ll_keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: for `HC_ACTION`, `lparam` points to a valid `KBDLLHOOKSTRUCT`.
        let k = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let msg = wparam.0 as u32;
        let is_down = match msg {
            WM_KEYDOWN | WM_SYSKEYDOWN => Some(true),
            WM_KEYUP | WM_SYSKEYUP => Some(false),
            _ => None,
        };
        if let Some(down) = is_down
            && let Some(slot) = RUNTIME.get()
            && let Ok(mut guard) = slot.lock()
            && let Some(rt) = guard.as_mut()
        {
            let events = rt.machine.on_key(k.vkCode as u16, down, k.dwExtraInfo, now_secs());
            for ev in events {
                // Avoid double-firing Open/Stop when RegisterHotKey owns them.
                if (ev == HotkeyEvent::OpenTriggered && rt.use_registered_open)
                    || (ev == HotkeyEvent::StopTriggered && rt.use_registered_stop && k.vkCode as u16 != 0x1B)
                {
                    continue;
                }
                let _ = rt.tx.send(ev);
            }
        }
    }
    // SAFETY: always pass events down the hook chain; never swallow user input.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// Owns the Windows global hotkey + low-level hold-to-talk message-loop thread.
/// Dropping it unregisters all hotkeys, unhooks `WH_KEYBOARD_LL`, and exits the thread.
pub struct HotkeyManager {
    rx: Receiver<HotkeyEvent>,
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
    report: HotkeyRegistrationReport,
}

impl HotkeyManager {
    pub fn start(talk: Shortcut, stop: Option<Shortcut>, open: Option<Shortcut>) -> Result<Self, String> {
        let (tx, rx) = channel();
        let (ready_tx, ready_rx) = channel::<Result<(u32, HotkeyRegistrationReport), String>>();
        let generation = NEXT_GENERATION.fetch_add(1, Ordering::Relaxed);
        now_secs();

        let thread = std::thread::Builder::new()
            .name("freefall-hotkeys".into())
            .spawn(move || {
                // SAFETY: `RegisterHotKey`, `SetWindowsHookExW`, and `GetMessageW` run
                // on this dedicated thread and are cleaned up before exit.
                unsafe {
                    let mut report = HotkeyRegistrationReport::default();

                    let open_registered = if let Some(ref o) = open {
                        let mods = HOT_KEY_MODIFIERS(o.win32_modifiers() | MOD_NOREPEAT.0);
                        match RegisterHotKey(None, HOTKEY_ID_OPEN, mods, o.vk as u32) {
                            Ok(()) => true,
                            Err(_) => {
                                report.open_problem =
                                    Some(format!("{} is already held by Windows or another app.", o.display()));
                                false
                            }
                        }
                    } else {
                        false
                    };
                    report.open_registered = open_registered;

                    let stop_registered = if let Some(ref s) = stop {
                        let mods = HOT_KEY_MODIFIERS(s.win32_modifiers() | MOD_NOREPEAT.0);
                        match RegisterHotKey(None, HOTKEY_ID_STOP, mods, s.vk as u32) {
                            Ok(()) => true,
                            Err(_) => {
                                report.stop_problem =
                                    Some(format!("{} is already held by Windows or another app.", s.display()));
                                false
                            }
                        }
                    } else {
                        false
                    };
                    report.stop_registered = stop_registered;

                    let runtime = HookRuntime {
                        generation,
                        machine: HotkeyStateMachine::new(talk.clone(), stop.clone(), open.clone()),
                        tx: tx.clone(),
                        use_registered_open: open_registered,
                        use_registered_stop: stop_registered,
                    };
                    let slot = RUNTIME.get_or_init(|| Mutex::new(None));
                    *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(runtime);

                    let module = GetModuleHandleW(None).ok().map(|m| HINSTANCE(m.0));
                    let hook = match SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_keyboard_proc), module, 0) {
                        Ok(h) => {
                            report.talk_registered = true;
                            h
                        }
                        Err(e) => {
                            if open_registered {
                                let _ = UnregisterHotKey(None, HOTKEY_ID_OPEN);
                            }
                            if stop_registered {
                                let _ = UnregisterHotKey(None, HOTKEY_ID_STOP);
                            }
                            let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
                            if guard.as_ref().is_some_and(|rt| rt.generation == generation) {
                                *guard = None;
                            }
                            let _ = ready_tx.send(Err(format!("hotkeys: cannot install keyboard hook: {e}")));
                            return;
                        }
                    };

                    let tid = GetCurrentThreadId();
                    let _ = ready_tx.send(Ok((tid, report)));

                    let mut msg = MSG::default();
                    while let Pumped::Message = hooks::pumped(GetMessageW(&mut msg, None, 0, 0).0) {
                        if msg.message == WM_HOTKEY
                            && let Ok(mut guard) = slot.lock()
                            && let Some(rt) = guard.as_mut()
                        {
                            for ev in rt.machine.on_registered_hotkey(msg.wParam.0 as i32) {
                                let _ = rt.tx.send(ev);
                            }
                        }
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }

                    let _ = UnhookWindowsHookEx(hook);
                    if open_registered {
                        let _ = UnregisterHotKey(None, HOTKEY_ID_OPEN);
                    }
                    if stop_registered {
                        let _ = UnregisterHotKey(None, HOTKEY_ID_STOP);
                    }
                    if let Ok(mut guard) = slot.lock()
                        && guard.as_ref().is_some_and(|rt| rt.generation == generation)
                        && let Some(mut rt) = guard.take()
                    {
                        for ev in rt.machine.reset() {
                            let _ = rt.tx.send(ev);
                        }
                    }
                }
            })
            .map_err(|e| format!("hotkeys: {e}"))?;

        let (thread_id, report) = ready_rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| "hotkeys: message-loop thread did not start")??;

        Ok(Self {
            rx,
            thread_id,
            thread: Some(thread),
            report,
        })
    }

    pub fn report(&self) -> &HotkeyRegistrationReport {
        &self.report
    }

    /// Non-blocking drain of pending hotkey events.
    pub fn drain(&self) -> Vec<HotkeyEvent> {
        self.rx.try_iter().collect()
    }
}

impl Drop for HotkeyManager {
    fn drop(&mut self) {
        // SAFETY: sends `WM_QUIT` to end the hotkey thread's message loop cleanly.
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}
