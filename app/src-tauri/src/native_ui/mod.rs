pub mod desktop_clock;
pub mod desktop_widgets;
#[cfg(windows)]
pub mod dock;
pub mod genie;
#[cfg(windows)]
pub mod gpui_host;
#[cfg(windows)]
pub mod notch;
#[cfg(windows)]
pub mod popover;
#[cfg(windows)]
pub mod renderer;
#[cfg(windows)]
pub mod spotlight;

use crate::config::AppConfig;

pub fn sync_native_widgets(cfg: &AppConfig) {
    desktop_clock::sync_clock_widget(cfg);
    desktop_widgets::sync_cards(cfg);
    genie::set_genie_enabled(cfg.genie_effect);
}

#[cfg(not(windows))]
pub fn run_native_app() {}

#[cfg(windows)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeCliMode {
    Watchdog(u32),
    RestoreTaskbar,
    RunHost,
}

#[cfg(windows)]
pub fn parse_native_cli_mode(args: &[String]) -> NativeCliMode {
    if let Some(pos) = args.iter().position(|a| a == "--taskbar-watchdog") {
        if let Some(pid_str) = args.get(pos + 1) {
            if let Ok(pid) = pid_str.parse::<u32>() {
                return NativeCliMode::Watchdog(pid);
            }
        }
    }
    if args.iter().any(|a| a == "--restore-taskbar") {
        NativeCliMode::RestoreTaskbar
    } else {
        NativeCliMode::RunHost
    }
}

#[cfg(windows)]
pub fn run_native_app() {
    use std::sync::atomic::{AtomicIsize, Ordering};
    use std::sync::{Mutex, OnceLock};
    use windows::core::w;
    use windows::Win32::Foundation::{GetLastError, HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        RegisterHotKey, UnregisterHotKey, MOD_ALT, VK_SPACE,
    };
    use windows::Win32::UI::Shell::{
        Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
        DispatchMessageW, GetCursorPos, GetMessageW, LoadIconW, PostMessageW, PostQuitMessage,
        RegisterClassExW, SetForegroundWindow, SetProcessDPIAware, TrackPopupMenu,
        TranslateMessage, IDI_APPLICATION, MF_STRING, TPM_BOTTOMALIGN, TPM_LEFTALIGN,
        TPM_RETURNCMD, WM_APP, WM_DESTROY, WM_HOTKEY, WM_RBUTTONUP, WNDCLASSEXW,
    };

    let args: Vec<String> = std::env::args().collect();
    match parse_native_cli_mode(&args) {
        NativeCliMode::Watchdog(pid) => {
            crate::dock_win::run_taskbar_watchdog(pid);
            return;
        }
        NativeCliMode::RestoreTaskbar => {
            crate::dock_win::set_windows_taskbar_hidden(false);
            return;
        }
        NativeCliMode::RunHost => {}
    }

    unsafe {
        let _ = SetProcessDPIAware();
    }

    let _singleton_guard = unsafe {
        let m = CreateMutexW(None, true, w!("Local\\AntiBarNativeSingletonMutex"));
        if GetLastError().0 == 183 {
            return;
        }
        m
    };

    let initial_cfg = crate::config::load_config();
    if !initial_cfg.hide_windows_taskbar {
        crate::dock_win::restore_taskbar_if_orphaned();
    }

    struct TaskbarRestoreGuard;
    impl Drop for TaskbarRestoreGuard {
        fn drop(&mut self) {
            crate::dock_win::restore_taskbar_if_hidden();
        }
    }
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        crate::dock_win::restore_taskbar_if_hidden();
        prev_hook(info);
    }));
    let _taskbar_restore_guard = TaskbarRestoreGuard;

    const WM_APP_TRAY: u32 = WM_APP + 1;
    pub const WM_APP_RELOAD_CONFIG: u32 = WM_APP + 2;
    const WM_APP_TOGGLE_TASKBAR: u32 = WM_APP + 3;

    static TRAY_HWND: AtomicIsize = AtomicIsize::new(0);
    static ACTIVE_CFG: OnceLock<Mutex<AppConfig>> = OnceLock::new();

    fn launch_settings_app() {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let candidate = dir.join("anti-bar.exe");
                if candidate.exists() {
                    let _ = std::process::Command::new(candidate)
                        .arg("--settings")
                        .spawn();
                    return;
                }
            }
        }
        let _ = std::process::Command::new("anti-bar.exe")
            .arg("--settings")
            .spawn();
    }

    fn reload_all_from_disk() {
        let cfg = crate::config::load_config();
        if let Some(cell) = ACTIVE_CFG.get() {
            if let Ok(mut g) = cell.lock() {
                *g = cfg.clone();
            }
        }
        crate::dock_win::set_windows_taskbar_hidden(cfg.hide_windows_taskbar);
        crate::win_hook::set_win_key_hook_with_callback(cfg.use_win_key_for_launchpad, || {
            spotlight::toggle();
        });
        sync_native_widgets(&cfg);
        popover::update_config(cfg.clone());
        spotlight::update_config(cfg.clone());
        gpui_host::push_config(cfg);
    }

    fn toggle_taskbar_and_save() {
        let Some(cell) = ACTIVE_CFG.get() else {
            return;
        };
        let updated = {
            let Ok(mut g) = cell.lock() else {
                return;
            };
            g.hide_windows_taskbar = !g.hide_windows_taskbar;
            g.clone()
        };
        let _ = crate::config::save_config(&updated);
        crate::dock_win::set_windows_taskbar_hidden(updated.hide_windows_taskbar);
        gpui_host::push_config(updated);
    }

    let _ = ACTIVE_CFG.set(Mutex::new(initial_cfg.clone()));
    gpui_host::init_bus(initial_cfg.clone());

    crate::dock_win::set_windows_taskbar_hidden(initial_cfg.hide_windows_taskbar);
    crate::win_hook::set_win_key_hook_with_callback(initial_cfg.use_win_key_for_launchpad, || {
        spotlight::toggle();
    });
    sync_native_widgets(&initial_cfg);

    popover::init_popover();
    popover::update_config(initial_cfg.clone());
    spotlight::init_spotlight();
    spotlight::update_config(initial_cfg.clone());

    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_secs(2));
        crate::dock_win::trim_process_tree_memory();
    });

    unsafe extern "system" fn tray_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_APP_TRAY => {
                if lparam.0 as u32 == WM_RBUTTONUP {
                    let mut pt = POINT::default();
                    let _ = GetCursorPos(&mut pt);
                    let hmenu = CreatePopupMenu().unwrap_or_default();
                    let _ = AppendMenuW(hmenu, MF_STRING, 1, w!("Show / Hide Dock"));
                    let _ = AppendMenuW(hmenu, MF_STRING, 2, w!("Show / Hide Notch"));
                    let _ = AppendMenuW(hmenu, MF_STRING, 3, w!("Hide / Show Windows Taskbar"));
                    let _ = AppendMenuW(hmenu, MF_STRING, 4, w!("Spotlight (Alt+Space)"));
                    let _ = AppendMenuW(hmenu, MF_STRING, 5, w!("Anti-Bar Settings"));
                    let _ = AppendMenuW(hmenu, MF_STRING, 6, w!("Reload Config"));
                    let _ = AppendMenuW(hmenu, MF_STRING, 7, w!("Quit Anti-Bar"));
                    let _ = SetForegroundWindow(hwnd);
                    let cmd = TrackPopupMenu(
                        hmenu,
                        TPM_RETURNCMD | TPM_LEFTALIGN | TPM_BOTTOMALIGN,
                        pt.x,
                        pt.y,
                        0,
                        hwnd,
                        None,
                    );
                    let _ = DestroyMenu(hmenu);
                    match cmd.0 {
                        1 => gpui_host::request_toggle_dock(),
                        2 => gpui_host::request_toggle_notch(),
                        3 => toggle_taskbar_and_save(),
                        4 => spotlight::toggle(),
                        5 => launch_settings_app(),
                        6 => reload_all_from_disk(),
                        7 => {
                            crate::dock_win::restore_taskbar_if_hidden();
                            PostQuitMessage(0);
                            std::process::exit(0);
                        }
                        _ => {}
                    }
                }
                LRESULT(0)
            }
            WM_APP_RELOAD_CONFIG => {
                reload_all_from_disk();
                LRESULT(0)
            }
            WM_APP_TOGGLE_TASKBAR => {
                toggle_taskbar_and_save();
                LRESULT(0)
            }
            WM_HOTKEY => {
                if wparam.0 == 1 {
                    spotlight::toggle();
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                let nid = NOTIFYICONDATAW {
                    cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                    hWnd: hwnd,
                    uID: 1,
                    ..Default::default()
                };
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
                let _ = UnregisterHotKey(hwnd, 1);
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    std::thread::spawn(move || unsafe {
        let cls = w!("AntiBarNativeTrayHostClass");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(tray_wnd_proc),
            lpszClassName: cls,
            ..Default::default()
        };
        RegisterClassExW(&wc);

        let Ok(hwnd) = CreateWindowExW(
            Default::default(),
            cls,
            w!("Anti-Bar Native"),
            Default::default(),
            0,
            0,
            0,
            0,
            None,
            None,
            None,
            None,
        ) else {
            return;
        };
        TRAY_HWND.store(hwnd.0 as isize, Ordering::SeqCst);

        let mut tip = [0u16; 128];
        let label: Vec<u16> = "Anti-Bar (Dock + Notch)".encode_utf16().collect();
        let copy_len = label.len().min(127);
        tip[..copy_len].copy_from_slice(&label[..copy_len]);

        let nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_APP_TRAY,
            hIcon: LoadIconW(None, IDI_APPLICATION).unwrap_or_default(),
            szTip: tip,
            ..Default::default()
        };
        let _ = Shell_NotifyIconW(NIM_ADD, &nid);
        let _ = RegisterHotKey(hwnd, 1, MOD_ALT, VK_SPACE.0 as u32);

        let mut msg = windows::Win32::UI::WindowsAndMessaging::MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    });

    let dock_cfg = initial_cfg.clone();
    let notch_cfg = initial_cfg;
    gpui::Application::new().run(move |cx| {
        dock::open_gpui_dock(
            cx,
            dock_cfg,
            || launch_settings_app(),
            || {
                let h = TRAY_HWND.load(Ordering::SeqCst);
                if h != 0 {
                    unsafe {
                        let _ = PostMessageW(HWND(h as *mut _), WM_APP_TOGGLE_TASKBAR, WPARAM(0), LPARAM(0));
                    }
                }
            },
        );
        notch::open_gpui_notch(cx, notch_cfg, |x, y| {
            popover::toggle_at(x, y);
        });
    });
}
