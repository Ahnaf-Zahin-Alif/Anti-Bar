use std::sync::{Mutex, OnceLock};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HookLifecycle {
    Stopped,
    Starting { gen_id: u64 },
    Running { gen_id: u64, tid: u32 },
    Stopping { gen_id: u64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WinTapState {
    Idle,
    WinHeldAlone,
    WinComboUsed,
}

/// Pure Win-key tap state transition: returns `(next_state, should_trigger_tap)`.
pub fn transition_win_tap(
    state: WinTapState,
    is_win_key: bool,
    is_key_down: bool,
    is_key_up: bool,
) -> (WinTapState, bool) {
    if is_win_key {
        if is_key_down {
            (WinTapState::WinHeldAlone, false)
        } else if is_key_up {
            (WinTapState::Idle, state == WinTapState::WinHeldAlone)
        } else {
            (state, false)
        }
    } else if state == WinTapState::WinHeldAlone {
        (WinTapState::WinComboUsed, false)
    } else {
        (state, false)
    }
}

static HOOK_STATE: OnceLock<Mutex<(u64, HookLifecycle)>> = OnceLock::new();
static ON_WIN_TAP: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

fn hook_state() -> &'static Mutex<(u64, HookLifecycle)> {
    HOOK_STATE.get_or_init(|| Mutex::new((0, HookLifecycle::Stopped)))
}

pub fn set_win_key_hook_with_callback<F>(enabled: bool, on_tap: F)
where
    F: Fn() + Send + Sync + 'static,
{
    let _ = ON_WIN_TAP.set(Box::new(on_tap));
    let spawn_gen = {
        let mut guard = hook_state().lock().unwrap_or_else(|e| e.into_inner());
        if enabled {
            match guard.1 {
                HookLifecycle::Stopped | HookLifecycle::Stopping { .. } => {
                    guard.0 += 1;
                    let gen_id = guard.0;
                    guard.1 = HookLifecycle::Starting { gen_id };
                    Some(gen_id)
                }
                HookLifecycle::Starting { .. } | HookLifecycle::Running { .. } => None,
            }
        } else {
            match guard.1 {
                HookLifecycle::Starting { gen_id } => {
                    guard.1 = HookLifecycle::Stopping { gen_id };
                }
                HookLifecycle::Running { gen_id, tid } => {
                    guard.1 = HookLifecycle::Stopping { gen_id };
                    #[cfg(windows)]
                    unsafe {
                        use windows::Win32::Foundation::{LPARAM, WPARAM};
                        use windows::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_QUIT};
                        let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
                    }
                }
                HookLifecycle::Stopped | HookLifecycle::Stopping { .. } => {}
            }
            None
        }
    };
    #[cfg(windows)]
    if let Some(gen_id) = spawn_gen {
        spawn_hook_thread(gen_id);
    }
    #[cfg(not(windows))]
    let _ = spawn_gen;
}

#[cfg(feature = "tauri-app")]
pub fn set_win_key_hook_enabled(app: &tauri::AppHandle, enabled: bool) {
    use tauri::Emitter;
    let handle = app.clone();
    set_win_key_hook_with_callback(enabled, move || {
        let _ = handle.emit("antibar://win-key-tapped", ());
        crate::spawn_toggle_spotlight(handle.clone());
    });
}

#[cfg(windows)]
fn spawn_hook_thread(gen_id: u64) {
    use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, DispatchMessageW, GetMessageW, SetWindowsHookExW, TranslateMessage,
        UnhookWindowsHookEx, KBDLLHOOKSTRUCT, MSG, WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP,
        WM_SYSKEYDOWN,
    };

    static TAP_STATE: OnceLock<Mutex<WinTapState>> = OnceLock::new();

    unsafe extern "system" fn ll_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code >= 0 {
            let active = hook_state()
                .lock()
                .map(|g| matches!(g.1, HookLifecycle::Running { .. }))
                .unwrap_or(false);
            if active {
                let kb = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
                const VK_LWIN: u32 = 0x5B;
                const VK_RWIN: u32 = 0x5C;
                let msg = wparam.0 as u32;
                let is_win = kb.vkCode == VK_LWIN || kb.vkCode == VK_RWIN;
                let is_down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
                let is_up = msg == WM_KEYUP;

                let cell = TAP_STATE.get_or_init(|| Mutex::new(WinTapState::Idle));
                let triggered = if let Ok(mut st) = cell.lock() {
                    let (next, trig) = transition_win_tap(*st, is_win, is_down, is_up);
                    *st = next;
                    trig
                } else {
                    false
                };
                if triggered {
                    if let Some(cb) = ON_WIN_TAP.get() {
                        cb();
                    }
                    return LRESULT(1);
                }
            }
        }
        CallNextHookEx(None, code, wparam, lparam)
    }

    std::thread::spawn(move || unsafe {
        let tid = windows::Win32::System::Threading::GetCurrentThreadId();
        {
            let mut guard = hook_state().lock().unwrap_or_else(|e| e.into_inner());
            if guard.1 != (HookLifecycle::Starting { gen_id }) {
                return;
            }
            guard.1 = HookLifecycle::Running { gen_id, tid };
        }
        let Ok(hook) = SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_proc), None, 0) else {
            let mut guard = hook_state().lock().unwrap_or_else(|e| e.into_inner());
            if guard.0 == gen_id {
                guard.1 = HookLifecycle::Stopped;
            }
            return;
        };
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = UnhookWindowsHookEx(hook);
        if let Some(cell) = TAP_STATE.get() {
            if let Ok(mut st) = cell.lock() {
                *st = WinTapState::Idle;
            }
        }
        let mut guard = hook_state().lock().unwrap_or_else(|e| e.into_inner());
        if guard.0 == gen_id {
            guard.1 = HookLifecycle::Stopped;
        }
    });
}
