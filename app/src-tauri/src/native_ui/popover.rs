#![cfg(windows)]

use super::renderer::{LayeredCanvas, Rgba, WindowSlot};
use crate::audio_mixer::{self, AudioOutputDevice};
use crate::system_panels::{
    self, BluetoothStatus, SystemStatus, WifiNetwork, WindowsNotificationItem,
};
use std::sync::{Mutex, OnceLock};
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, RegisterClassExW, SetForegroundWindow, SW_SHOW, WA_INACTIVE,
    WM_ACTIVATE, WM_APP, WM_DESTROY, WM_KEYDOWN, WM_LBUTTONUP, WNDCLASSEXW, WS_EX_LAYERED,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const WM_APP_POPOVER_SHOW: u32 = WM_APP + 30;
const WM_APP_POPOVER_REFRESH: u32 = WM_APP + 31;
const POP_W: i32 = 360;
const POP_H: i32 = 420;

#[derive(Clone, Copy, PartialEq)]
enum PopoverTab {
    Control,
    Alerts,
    Power,
}

struct PopoverState {
    x: i32,
    y: i32,
    tab: PopoverTab,
    sys: SystemStatus,
    bt: BluetoothStatus,
    brightness: u32,
    wifi: Vec<WifiNetwork>,
    outputs: Vec<AudioOutputDevice>,
    notifs: Vec<WindowsNotificationItem>,
}

static POP_SLOT: WindowSlot = WindowSlot::new();
static POP_STATE: OnceLock<Mutex<PopoverState>> = OnceLock::new();

pub fn init_popover() {
    let _ = POP_STATE.get_or_init(|| {
        Mutex::new(PopoverState {
            x: 780,
            y: 160,
            tab: PopoverTab::Control,
            sys: SystemStatus::default(),
            bt: BluetoothStatus::default(),
            brightness: 70,
            wifi: Vec::new(),
            outputs: Vec::new(),
            notifs: Vec::new(),
        })
    });

    std::thread::spawn(|| unsafe {
        let cls = w!("AntiBarNativePopoverClass");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wnd_proc),
            lpszClassName: cls,
            ..Default::default()
        };
        RegisterClassExW(&wc);

        let Ok(hwnd) = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            cls,
            w!("Anti-Bar Control Center"),
            WS_POPUP,
            780,
            160,
            POP_W,
            POP_H,
            None,
            None,
            None,
            None,
        ) else {
            return;
        };
        POP_SLOT.set_created(hwnd, false);

        let mut msg = windows::Win32::UI::WindowsAndMessaging::MSG::default();
        while windows::Win32::UI::WindowsAndMessaging::GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = windows::Win32::UI::WindowsAndMessaging::TranslateMessage(&msg);
            windows::Win32::UI::WindowsAndMessaging::DispatchMessageW(&msg);
        }
    });
}

pub fn toggle_at(x: i32, y: i32) {
    if POP_SLOT.is_visible() {
        hide();
        return;
    }
    if let Some(cell) = POP_STATE.get() {
        if let Ok(mut st) = cell.lock() {
            st.x = x;
            st.y = y;
        }
    }
    POP_SLOT.set_visible(true, SW_SHOW);
    POP_SLOT.post(WM_APP_POPOVER_SHOW);
    refresh_async();
}

pub fn hide() {
    POP_SLOT.set_visible(false, SW_SHOW);
}

fn refresh_async() {
    std::thread::spawn(|| {
        let sys = system_panels::get_system_status();
        let bt = system_panels::get_bluetooth_status();
        let br = system_panels::get_brightness().unwrap_or(70);
        let wifi = system_panels::list_wifi_networks();
        let outputs = audio_mixer::list_output_devices();
        let notifs = system_panels::list_notifications(false).items;
        if let Some(cell) = POP_STATE.get() {
            if let Ok(mut st) = cell.lock() {
                st.sys = sys;
                st.bt = bt;
                st.brightness = br;
                st.wifi = wifi;
                st.outputs = outputs;
                st.notifs = notifs;
            }
        }
        if POP_SLOT.is_visible() {
            POP_SLOT.post(WM_APP_POPOVER_REFRESH);
        }
    });
}

unsafe fn paint(hwnd: HWND, canvas: &mut LayeredCanvas) {
    let Some(cell) = POP_STATE.get() else {
        return;
    };
    let Ok(st) = cell.lock() else {
        return;
    };
    if canvas.ensure_size(POP_W, POP_H).is_err() {
        return;
    }
    canvas.begin_draw();

    canvas.fill_rounded_rect(4.0, 4.0, (POP_W - 8) as f32, (POP_H - 8) as f32, 20.0, Rgba::new(0.07, 0.08, 0.11, 0.94));
    canvas.stroke_rounded_rect(4.0, 4.0, (POP_W - 8) as f32, (POP_H - 8) as f32, 20.0, 1.0, Rgba::new(1.0, 1.0, 1.0, 0.16));

    // Tabs
    let tabs = [
        (PopoverTab::Control, "Control", 18.0),
        (PopoverTab::Alerts, "Alerts", 128.0),
        (PopoverTab::Power, "Power", 238.0),
    ];
    for (t, label, tx) in tabs {
        let active = st.tab == t;
        canvas.fill_rounded_rect(
            tx,
            16.0,
            102.0,
            28.0,
            9.0,
            if active {
                Rgba::new(0.24, 0.52, 0.96, 0.42)
            } else {
                Rgba::new(1.0, 1.0, 1.0, 0.06)
            },
        );
        canvas.draw_text(label, tx, 16.0, 102.0, 28.0, 12.0, 1, 0, Rgba::new(1.0, 1.0, 1.0, 0.95));
    }

    match st.tab {
        PopoverTab::Control => {
            // Wi-Fi + Bluetooth pills
            let connected_wifi = st.wifi.iter().find(|w| w.connected);
            let wifi_on = connected_wifi.is_some();
            canvas.fill_rounded_rect(18.0, 58.0, 158.0, 46.0, 12.0, if wifi_on { Rgba::new(0.20, 0.48, 0.95, 0.35) } else { Rgba::new(1.0, 1.0, 1.0, 0.06) });
            let wifi_sub = connected_wifi.map(|w| w.ssid.as_str()).unwrap_or("Disconnected");
            canvas.draw_text("Wi-Fi", 28.0, 62.0, 138.0, 20.0, 12.5, 1, -1, Rgba::new(1.0, 1.0, 1.0, 0.96));
            canvas.draw_text(wifi_sub, 28.0, 80.0, 138.0, 18.0, 10.5, 0, -1, Rgba::new(0.75, 0.82, 0.94, 0.85));

            let bt_on = st.bt.enabled;
            canvas.fill_rounded_rect(184.0, 58.0, 158.0, 46.0, 12.0, if bt_on { Rgba::new(0.20, 0.48, 0.95, 0.35) } else { Rgba::new(1.0, 1.0, 1.0, 0.06) });
            canvas.draw_text("Bluetooth", 194.0, 62.0, 138.0, 20.0, 12.5, 1, -1, Rgba::new(1.0, 1.0, 1.0, 0.96));
            canvas.draw_text(if bt_on { "On" } else { "Off" }, 194.0, 80.0, 138.0, 18.0, 10.5, 0, -1, Rgba::new(0.75, 0.82, 0.94, 0.85));

            // Brightness bar
            canvas.fill_rounded_rect(18.0, 114.0, 324.0, 44.0, 12.0, Rgba::new(1.0, 1.0, 1.0, 0.06));
            canvas.draw_text(&format!("Brightness ({}%)", st.brightness), 28.0, 116.0, 200.0, 20.0, 11.5, 1, -1, Rgba::new(1.0, 1.0, 1.0, 0.92));
            canvas.fill_rounded_rect(28.0, 140.0, 304.0, 8.0, 4.0, Rgba::new(1.0, 1.0, 1.0, 0.14));
            let bw = (304.0 * (st.brightness.clamp(0, 100) as f32 / 100.0)).max(8.0);
            canvas.fill_rounded_rect(28.0, 140.0, bw, 8.0, 4.0, Rgba::new(0.95, 0.82, 0.38, 0.95));

            // Battery
            let bat_txt = if st.sys.has_battery {
                format!("Battery: {}%{}", st.sys.battery_percent, if st.sys.ac_online { " (Charging)" } else { "" })
            } else {
                "AC Power".into()
            };
            canvas.draw_text(&bat_txt, 20.0, 166.0, 320.0, 20.0, 11.5, 0, -1, Rgba::new(0.75, 0.82, 0.92, 0.86));

            // Output Devices
            canvas.draw_text("Audio Output", 20.0, 192.0, 320.0, 20.0, 12.0, 1, -1, Rgba::new(1.0, 1.0, 1.0, 0.95));
            for (i, dev) in st.outputs.iter().take(4).enumerate() {
                let ry = 216.0 + i as f32 * 34.0;
                let bg = if dev.is_default { Rgba::new(0.24, 0.52, 0.96, 0.34) } else { Rgba::new(1.0, 1.0, 1.0, 0.05) };
                canvas.fill_rounded_rect(18.0, ry, 324.0, 28.0, 8.0, bg);
                canvas.draw_text(&dev.name, 28.0, ry, 304.0, 28.0, 11.5, 0, -1, Rgba::new(1.0, 1.0, 1.0, 0.92));
            }
        }
        PopoverTab::Alerts => {
            canvas.fill_rounded_rect(240.0, 56.0, 102.0, 24.0, 8.0, Rgba::new(1.0, 1.0, 1.0, 0.08));
            canvas.draw_text("Clear All", 240.0, 56.0, 102.0, 24.0, 11.0, 1, 0, Rgba::new(1.0, 1.0, 1.0, 0.90));
            if st.notifs.is_empty() {
                canvas.draw_text("No new notifications", 20.0, 150.0, 320.0, 30.0, 13.0, 0, 0, Rgba::new(0.70, 0.76, 0.86, 0.85));
            } else {
                for (i, n) in st.notifs.iter().take(5).enumerate() {
                    let ry = 90.0 + i as f32 * 58.0;
                    canvas.fill_rounded_rect(18.0, ry, 324.0, 50.0, 10.0, Rgba::new(1.0, 1.0, 1.0, 0.06));
                    canvas.draw_text(&n.title, 28.0, ry + 4.0, 304.0, 20.0, 12.0, 1, -1, Rgba::new(1.0, 1.0, 1.0, 0.96));
                    canvas.draw_text(&n.body, 28.0, ry + 24.0, 304.0, 20.0, 11.0, 0, -1, Rgba::new(0.74, 0.80, 0.90, 0.85));
                }
            }
        }
        PopoverTab::Power => {
            let actions = [("Lock", "lock"), ("Sleep", "sleep"), ("Restart", "restart"), ("Shutdown", "shutdown")];
            for (i, (label, _)) in actions.iter().enumerate() {
                let ry = 66.0 + i as f32 * 48.0;
                canvas.fill_rounded_rect(18.0, ry, 324.0, 38.0, 10.0, Rgba::new(1.0, 1.0, 1.0, 0.07));
                canvas.draw_text(label, 28.0, ry, 304.0, 38.0, 13.0, 1, 0, Rgba::new(1.0, 1.0, 1.0, 0.95));
            }
        }
    }

    canvas.end_draw_and_present(hwnd, st.x, st.y);
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    static CANVAS: OnceLock<Mutex<Option<LayeredCanvas>>> = OnceLock::new();

    match msg {
        WM_ACTIVATE => {
            if (wparam.0 & 0xffff) as u32 == WA_INACTIVE {
                hide();
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if wparam.0 == 0x1B {
                hide();
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let lx = (lparam.0 & 0xffff) as i16 as f32;
            let ly = ((lparam.0 >> 16) & 0xffff) as i16 as f32;
            let mut need_refresh = false;
            if let Some(cell) = POP_STATE.get() {
                if let Ok(mut st) = cell.lock() {
                    if ly >= 16.0 && ly <= 44.0 {
                        if lx >= 18.0 && lx <= 120.0 {
                            st.tab = PopoverTab::Control;
                        } else if lx >= 128.0 && lx <= 230.0 {
                            st.tab = PopoverTab::Alerts;
                        } else if lx >= 238.0 && lx <= 340.0 {
                            st.tab = PopoverTab::Power;
                        }
                    } else if st.tab == PopoverTab::Control {
                        if ly >= 58.0 && ly <= 104.0 && lx >= 18.0 && lx <= 176.0 {
                            hide();
                            let _ = crate::dock_win::launch_path("ms-settings:network-wifi", None);
                        } else if ly >= 58.0 && ly <= 104.0 && lx >= 184.0 && lx <= 342.0 {
                            let next = !st.bt.enabled;
                            std::thread::spawn(move || {
                                let _ = system_panels::set_bluetooth_enabled(next);
                                refresh_async();
                            });
                        } else if ly >= 114.0 && ly <= 158.0 && lx >= 28.0 && lx <= 332.0 {
                            let pct = (((lx - 28.0) / 304.0) * 100.0).round().clamp(0.0, 100.0) as u32;
                            st.brightness = pct;
                            std::thread::spawn(move || {
                                let _ = system_panels::set_brightness(pct);
                            });
                        } else if ly >= 216.0 {
                            let idx = ((ly - 216.0) / 34.0) as usize;
                            if let Some(dev) = st.outputs.get(idx).cloned() {
                                std::thread::spawn(move || {
                                    let _ = audio_mixer::set_default_output_device(&dev.id);
                                    refresh_async();
                                });
                            }
                        }
                    } else if st.tab == PopoverTab::Alerts && ly >= 56.0 && ly <= 80.0 && lx >= 240.0 {
                        std::thread::spawn(|| {
                            let _ = system_panels::clear_all_notifications();
                            refresh_async();
                        });
                    } else if st.tab == PopoverTab::Power && ly >= 66.0 {
                        let idx = ((ly - 66.0) / 48.0) as usize;
                        let acts = ["lock", "sleep", "restart", "shutdown"];
                        if let Some(act) = acts.get(idx) {
                            let act = (*act).to_string();
                            hide();
                            std::thread::spawn(move || {
                                let _ = system_panels::execute_power_action(&act);
                            });
                        }
                    }
                    need_refresh = true;
                }
            }
            if need_refresh {
                POP_SLOT.post(WM_APP_POPOVER_REFRESH);
            }
            LRESULT(0)
        }
        WM_APP_POPOVER_SHOW => {
            let c_cell = CANVAS.get_or_init(|| Mutex::new(LayeredCanvas::new().ok()));
            if let Ok(mut cg) = c_cell.lock() {
                if let Some(c) = cg.as_mut() {
                    paint(hwnd, c);
                }
            }
            let _ = SetForegroundWindow(hwnd);
            LRESULT(0)
        }
        WM_APP_POPOVER_REFRESH => {
            let c_cell = CANVAS.get_or_init(|| Mutex::new(LayeredCanvas::new().ok()));
            if let Ok(mut cg) = c_cell.lock() {
                if let Some(c) = cg.as_mut() {
                    paint(hwnd, c);
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            POP_SLOT.set_destroyed();
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
