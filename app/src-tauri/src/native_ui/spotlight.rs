#![cfg(windows)]

use super::renderer::{
    monitor_rect_for_config, surface_palette, LayeredCanvas, WindowSlot,
};
use crate::config::AppConfig;
use crate::dock_win;
use crate::spotlight::{self, SpotlightEntry};
use std::sync::{Mutex, OnceLock};
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, LoadCursorW, PostMessageW, RegisterClassExW,
    SetForegroundWindow, IDC_ARROW, SW_SHOW, WA_INACTIVE, WM_ACTIVATE, WM_APP, WM_CHAR,
    WM_DESTROY, WM_KEYDOWN, WM_LBUTTONUP, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

const WM_APP_SPOT_SHOW: u32 = WM_APP + 40;
const WM_APP_SPOT_REDRAW: u32 = WM_APP + 41;
const SPOT_W: i32 = 640;
const SPOT_H: i32 = 420;

enum IndexState {
    Unindexed,
    Ready(Vec<SpotlightEntry>),
}

impl IndexState {
    fn entries(&self) -> &[SpotlightEntry] {
        match self {
            Self::Unindexed => &[],
            Self::Ready(v) => v.as_slice(),
        }
    }
}

struct SpotlightState {
    cfg: AppConfig,
    query: String,
    math_answer: Option<String>,
    results: Vec<SpotlightEntry>,
    index: IndexState,
    selected: usize,
}

static SPOT_SLOT: WindowSlot = WindowSlot::new();
static SPOT_STATE: OnceLock<Mutex<SpotlightState>> = OnceLock::new();

pub fn init_spotlight() {
    let _ = SPOT_STATE.get_or_init(|| {
        Mutex::new(SpotlightState {
            cfg: AppConfig::default(),
            query: String::new(),
            math_answer: None,
            results: Vec::new(),
            index: IndexState::Unindexed,
            selected: 0,
        })
    });

    std::thread::spawn(|| unsafe {
        let cls = w!("AntiBarNativeSpotlightClass");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wnd_proc),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: cls,
            ..Default::default()
        };
        RegisterClassExW(&wc);

        let Ok(hwnd) = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            cls,
            w!("Anti-Bar Spotlight"),
            WS_POPUP,
            0,
            0,
            SPOT_W,
            SPOT_H,
            None,
            None,
            None,
            None,
        ) else {
            return;
        };
        SPOT_SLOT.set_created(hwnd, false);

        let mut msg = windows::Win32::UI::WindowsAndMessaging::MSG::default();
        while windows::Win32::UI::WindowsAndMessaging::GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = windows::Win32::UI::WindowsAndMessaging::TranslateMessage(&msg);
            windows::Win32::UI::WindowsAndMessaging::DispatchMessageW(&msg);
        }
    });
}

pub fn toggle() {
    if SPOT_SLOT.is_visible() {
        hide();
        return;
    }
    let need_index = SPOT_STATE
        .get()
        .and_then(|c| c.lock().ok())
        .map(|s| matches!(s.index, IndexState::Unindexed))
        .unwrap_or(false);
    if need_index {
        let indexed = spotlight::index_installed_apps();
        if let Some(cell) = SPOT_STATE.get() {
            if let Ok(mut st) = cell.lock() {
                st.index = IndexState::Ready(indexed);
            }
        }
    }
    if let Some(cell) = SPOT_STATE.get() {
        if let Ok(mut st) = cell.lock() {
            st.query.clear();
            st.math_answer = None;
            st.selected = 0;
            st.results = st.index.entries().iter().take(7).cloned().collect();
        }
    }
    SPOT_SLOT.set_visible(true, SW_SHOW);
    SPOT_SLOT.post(WM_APP_SPOT_SHOW);
}

pub fn update_config(cfg: AppConfig) {
    if let Some(cell) = SPOT_STATE.get() {
        if let Ok(mut st) = cell.lock() {
            st.cfg = cfg;
        }
    }
    if SPOT_SLOT.is_visible() {
        SPOT_SLOT.post(WM_APP_SPOT_REDRAW);
    }
}

pub fn hide() {
    SPOT_SLOT.set_visible(false, SW_SHOW);
}

fn update_search(st: &mut SpotlightState) {
    st.math_answer = spotlight::eval_math_expr(&st.query).map(|v| {
        if (v.fract()).abs() < 1e-9 {
            format!("= {:.0}", v)
        } else {
            format!("= {:.4}", v)
        }
    });
    st.results = if st.query.trim().is_empty() {
        st.index.entries().iter().take(7).cloned().collect()
    } else {
        spotlight::filter_spotlight_entries(st.index.entries(), &st.query.to_ascii_lowercase(), 7)
    };
    st.selected = 0;
}

unsafe fn paint(hwnd: HWND, canvas: &mut LayeredCanvas) {
    let Some(cell) = SPOT_STATE.get() else {
        return;
    };
    let Ok(st) = cell.lock() else {
        return;
    };

    let mon = monitor_rect_for_config(&st.cfg, false);
    let wx = mon.left + ((mon.right - mon.left) - SPOT_W) / 2;
    let wy = mon.top + ((mon.bottom - mon.top) - SPOT_H) / 3;

    if canvas.ensure_size(SPOT_W, SPOT_H).is_err() {
        return;
    }
    let pal = surface_palette(&st.cfg.theme, &st.cfg.glass_material);
    canvas.begin_draw();

    canvas.fill_rounded_rect(4.0, 4.0, (SPOT_W - 8) as f32, (SPOT_H - 8) as f32, pal.radius_dock + 2.0, pal.bg);
    canvas.stroke_rounded_rect(4.0, 4.0, (SPOT_W - 8) as f32, (SPOT_H - 8) as f32, pal.radius_dock + 2.0, 1.0, pal.border);

    canvas.fill_rounded_rect(18.0, 18.0, (SPOT_W - 36) as f32, 46.0, 12.0, pal.card);
    let prompt = if st.query.is_empty() {
        "Search apps or calculate (e.g. 24 * 18)..."
    } else {
        st.query.as_str()
    };
    let p_col = if st.query.is_empty() { pal.muted } else { pal.fg };
    canvas.draw_text(prompt, 30.0, 18.0, 460.0, 46.0, 16.0, 0, -1, p_col);

    if let Some(ans) = &st.math_answer {
        canvas.draw_text(ans, 480.0, 18.0, 130.0, 46.0, 16.0, 1, 1, pal.fg);
    }

    for (i, item) in st.results.iter().take(7).enumerate() {
        let ry = 76.0 + i as f32 * 46.0;
        let bg = if i == st.selected { pal.accent } else { pal.card };
        canvas.fill_rounded_rect(18.0, ry, (SPOT_W - 36) as f32, 40.0, 10.0, bg);
        canvas.draw_text(&item.name, 30.0, ry + 2.0, 420.0, 22.0, 13.5, 1, -1, pal.fg);
        canvas.draw_text(&item.kind, 460.0, ry + 2.0, 148.0, 22.0, 11.0, 0, 1, pal.muted);
    }

    canvas.end_draw_and_present(hwnd, wx, wy);
}

fn launch_selected() {
    let target = SPOT_STATE.get().and_then(|c| {
        let st = c.lock().ok()?;
        st.results.get(st.selected).map(|e| e.path.clone())
    });
    hide();
    if let Some(p) = target {
        let _ = dock_win::launch_path(&p, None);
    }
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
        WM_CHAR => {
            if let Some(ch) = char::from_u32(wparam.0 as u32) {
                if !ch.is_control() {
                    if let Some(cell) = SPOT_STATE.get() {
                        if let Ok(mut st) = cell.lock() {
                            st.query.push(ch);
                            update_search(&mut st);
                        }
                    }
                    let _ = PostMessageW(hwnd, WM_APP_SPOT_REDRAW, WPARAM(0), LPARAM(0));
                }
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u32;
            match vk {
                0x1B => hide(),
                0x0D => launch_selected(),
                0x08 => {
                    if let Some(cell) = SPOT_STATE.get() {
                        if let Ok(mut st) = cell.lock() {
                            st.query.pop();
                            update_search(&mut st);
                        }
                    }
                    let _ = PostMessageW(hwnd, WM_APP_SPOT_REDRAW, WPARAM(0), LPARAM(0));
                }
                0x26 => {
                    if let Some(cell) = SPOT_STATE.get() {
                        if let Ok(mut st) = cell.lock() {
                            st.selected = st.selected.saturating_sub(1);
                        }
                    }
                    let _ = PostMessageW(hwnd, WM_APP_SPOT_REDRAW, WPARAM(0), LPARAM(0));
                }
                0x28 => {
                    if let Some(cell) = SPOT_STATE.get() {
                        if let Ok(mut st) = cell.lock() {
                            let max_i = st.results.len().min(7).saturating_sub(1);
                            st.selected = (st.selected + 1).min(max_i);
                        }
                    }
                    let _ = PostMessageW(hwnd, WM_APP_SPOT_REDRAW, WPARAM(0), LPARAM(0));
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let ly = ((lparam.0 >> 16) & 0xffff) as i16 as f32;
            if ly >= 76.0 {
                let idx = ((ly - 76.0) / 46.0) as usize;
                if let Some(cell) = SPOT_STATE.get() {
                    if let Ok(mut st) = cell.lock() {
                        if idx < st.results.len() {
                            st.selected = idx;
                        }
                    }
                }
                launch_selected();
            }
            LRESULT(0)
        }
        WM_APP_SPOT_SHOW => {
            let c_cell = CANVAS.get_or_init(|| Mutex::new(LayeredCanvas::new().ok()));
            if let Ok(mut cg) = c_cell.lock() {
                if let Some(c) = cg.as_mut() {
                    paint(hwnd, c);
                }
            }
            let _ = SetForegroundWindow(hwnd);
            LRESULT(0)
        }
        WM_APP_SPOT_REDRAW => {
            let c_cell = CANVAS.get_or_init(|| Mutex::new(LayeredCanvas::new().ok()));
            if let Ok(mut cg) = c_cell.lock() {
                if let Some(c) = cg.as_mut() {
                    paint(hwnd, c);
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            SPOT_SLOT.set_destroyed();
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
