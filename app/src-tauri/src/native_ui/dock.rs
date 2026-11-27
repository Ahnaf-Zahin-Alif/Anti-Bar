#![cfg(windows)]

use super::renderer::{
    decode_png_data_url, exp_smooth, monitor_rect_for_config, FrameTimer, LayeredCanvas, Rgba,
    WindowSlot,
};
use crate::config::AppConfig;
use crate::dock_win::{self, RunningWindow, TrashInfo};
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, GetCursorPos,
    KillTimer, RegisterClassExW, SetForegroundWindow, SetTimer, ShowWindow, TrackPopupMenu,
    MF_STRING, SW_SHOWNOACTIVATE, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD, WM_APP,
    WM_DESTROY, WM_LBUTTONUP, WM_MOUSEMOVE, WM_RBUTTONUP, WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const WM_MOUSELEAVE: u32 = 0x02A3;

pub const WM_APP_DOCK_CONFIG: u32 = WM_APP + 20;
const TIMER_ANIM: usize = 1;
const TIMER_POLL: usize = 2;

#[derive(Clone)]
struct DockEntry {
    id: String,
    label: String,
    path: String,
    args: Option<String>,
    hwnd: Option<isize>,
    is_running: bool,
    is_focused: bool,
    kind: DockEntryKind,
    icon_key: Option<String>,
    scale: f32,
    target_scale: f32,
}

#[derive(Clone, Copy, PartialEq)]
enum DockEntryKind {
    App,
    Downloads,
    Trash,
    Settings,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DockVisibility {
    Visible,
    AutoHidden,
    FullscreenHidden,
    TrayHidden,
}

struct DockState {
    cfg: AppConfig,
    entries: Vec<DockEntry>,
    icons: HashMap<String, (Vec<u8>, u32, u32)>,
    trash: TrashInfo,
    hover_x: Option<f32>,
    hover_y: Option<f32>,
    autohide_offset: f32, // 0.0 = shown, 1.0 = hidden
    visibility: DockVisibility,
    animating: bool,
}

static DOCK_SLOT: WindowSlot = WindowSlot::new();
static DOCK_STATE: OnceLock<Mutex<DockState>> = OnceLock::new();
static ON_OPEN_SETTINGS: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();
static ON_TOGGLE_TASKBAR: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

pub fn spawn_dock(
    cfg: AppConfig,
    on_settings: impl Fn() + Send + Sync + 'static,
    on_toggle_taskbar: impl Fn() + Send + Sync + 'static,
) {
    let _ = ON_OPEN_SETTINGS.set(Box::new(on_settings));
    let _ = ON_TOGGLE_TASKBAR.set(Box::new(on_toggle_taskbar));
    let _ = DOCK_STATE.get_or_init(|| {
        Mutex::new(DockState {
            cfg: cfg.clone(),
            entries: Vec::new(),
            icons: HashMap::new(),
            trash: TrashInfo::default(),
            hover_x: None,
            hover_y: None,
            autohide_offset: 0.0,
            visibility: DockVisibility::Visible,
            animating: true,
        })
    });

    std::thread::spawn(move || unsafe {
        let _ = windows::Win32::System::Com::CoInitializeEx(
            None,
            windows::Win32::System::Com::COINIT_APARTMENTTHREADED,
        );
        let cls = w!("AntiBarNativeDockClass");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wnd_proc),
            lpszClassName: cls,
            ..Default::default()
        };
        RegisterClassExW(&wc);

        let Ok(hwnd) = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
            cls,
            w!("Anti-Bar Dock"),
            WS_POPUP,
            0,
            0,
            600,
            120,
            None,
            None,
            None,
            None,
        ) else {
            return;
        };
        DOCK_SLOT.set_created(hwnd, true);
        refresh_entries();
        let _ = SetTimer(hwnd, TIMER_POLL, 600, None);
        let _ = SetTimer(hwnd, TIMER_ANIM, 16, None);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);

        let mut msg = windows::Win32::UI::WindowsAndMessaging::MSG::default();
        while windows::Win32::UI::WindowsAndMessaging::GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = windows::Win32::UI::WindowsAndMessaging::TranslateMessage(&msg);
            windows::Win32::UI::WindowsAndMessaging::DispatchMessageW(&msg);
        }
    });
}

pub fn update_config(cfg: AppConfig) {
    if let Some(cell) = DOCK_STATE.get() {
        if let Ok(mut st) = cell.lock() {
            st.cfg = cfg;
            st.animating = true;
        }
    }
    refresh_entries();
    DOCK_SLOT.post(WM_APP_DOCK_CONFIG);
}

pub fn toggle_visibility() {
    let next_vis = !DOCK_SLOT.is_visible();
    if let Some(cell) = DOCK_STATE.get() {
        if let Ok(mut st) = cell.lock() {
            st.visibility = if next_vis {
                DockVisibility::Visible
            } else {
                DockVisibility::TrayHidden
            };
        }
    }
    DOCK_SLOT.set_visible(next_vis, SW_SHOWNOACTIVATE);
    if next_vis {
        DOCK_SLOT.post(WM_APP_DOCK_CONFIG);
    }
}

fn refresh_entries() {
    let running: Vec<RunningWindow> = dock_win::enumerate_running_windows();
    let trash = dock_win::query_recycle_bin();
    let fs_active = dock_win::is_fullscreen_active();
    let Some(cell) = DOCK_STATE.get() else {
        return;
    };
    let Ok(mut st) = cell.lock() else {
        return;
    };

    let prev_scales: HashMap<String, f32> =
        st.entries.iter().map(|e| (e.id.clone(), e.scale)).collect();

    let mut next = Vec::new();
    let mut used_hwnds = HashSet::new();
    let mut active_icon_keys = HashSet::new();

    let pinned = st.cfg.pinned_apps.clone();
    for p in &pinned {
        let p_exe = p.path.rsplit(['\\', '/']).next().unwrap_or(&p.path).to_ascii_lowercase();
        let matched = running.iter().find(|r| {
            let r_exe = r.exe_name.to_ascii_lowercase();
            r_exe == p_exe || r.exe_path.eq_ignore_ascii_case(&p.path)
        });
        if let Some(rw) = matched {
            used_hwnds.insert(rw.hwnd);
        }
        let key = format!("pin:{}", p.id);
        if !st.icons.contains_key(&key) {
            let icon_url = p
                .icon_data_url
                .clone()
                .or_else(|| matched.and_then(|m| m.icon_data_url.clone()))
                .or_else(|| dock_win::extract_path_icon_data_url(&p.path));
            if let Some(u) = icon_url {
                if let Some(dec) = decode_png_data_url(&u) {
                    st.icons.insert(key.clone(), dec);
                }
            }
        }
        let icon_key = if st.icons.contains_key(&key) {
            active_icon_keys.insert(key.clone());
            Some(key)
        } else {
            None
        };
        next.push(DockEntry {
            id: p.id.clone(),
            label: p.name.clone(),
            path: p.path.clone(),
            args: p.args.clone(),
            hwnd: matched.map(|m| m.hwnd),
            is_running: matched.is_some(),
            is_focused: matched.map(|m| m.is_focused).unwrap_or(false),
            kind: DockEntryKind::App,
            icon_key,
            scale: *prev_scales.get(&p.id).unwrap_or(&1.0),
            target_scale: 1.0,
        });
    }

    for rw in &running {
        if used_hwnds.contains(&rw.hwnd) {
            continue;
        }
        let id = format!("run:{}", rw.hwnd);
        let key = format!("exe:{}", rw.exe_name.to_ascii_lowercase());
        if !st.icons.contains_key(&key) {
            if let Some(u) = rw.icon_data_url.as_ref() {
                if let Some(dec) = decode_png_data_url(u) {
                    st.icons.insert(key.clone(), dec);
                }
            }
        }
        let icon_key = if st.icons.contains_key(&key) {
            active_icon_keys.insert(key.clone());
            Some(key)
        } else {
            None
        };
        next.push(DockEntry {
            id: id.clone(),
            label: rw.title.clone(),
            path: rw.exe_path.clone(),
            args: None,
            hwnd: Some(rw.hwnd),
            is_running: true,
            is_focused: rw.is_focused,
            kind: DockEntryKind::App,
            icon_key,
            scale: *prev_scales.get(&id).unwrap_or(&1.0),
            target_scale: 1.0,
        });
    }

    next.push(DockEntry {
        id: "__downloads__".into(),
        label: "Downloads".into(),
        path: String::new(),
        args: None,
        hwnd: None,
        is_running: false,
        is_focused: false,
        kind: DockEntryKind::Downloads,
        icon_key: None,
        scale: *prev_scales.get("__downloads__").unwrap_or(&1.0),
        target_scale: 1.0,
    });

    next.push(DockEntry {
        id: "__trash__".into(),
        label: if trash.items > 0 {
            format!("Trash ({})", trash.items)
        } else {
            "Trash".into()
        },
        path: String::new(),
        args: None,
        hwnd: None,
        is_running: false,
        is_focused: false,
        kind: DockEntryKind::Trash,
        icon_key: None,
        scale: *prev_scales.get("__trash__").unwrap_or(&1.0),
        target_scale: 1.0,
    });

    next.push(DockEntry {
        id: "__settings__".into(),
        label: "Settings".into(),
        path: String::new(),
        args: None,
        hwnd: None,
        is_running: false,
        is_focused: false,
        kind: DockEntryKind::Settings,
        icon_key: None,
        scale: *prev_scales.get("__settings__").unwrap_or(&1.0),
        target_scale: 1.0,
    });

    if st.icons.len() > 64 {
        st.icons.retain(|k, _| active_icon_keys.contains(k));
    }
    st.entries = next;
    st.trash = trash;
    if st.visibility != DockVisibility::TrayHidden {
        let next_vis = if st.cfg.hide_in_fullscreen && fs_active {
            DockVisibility::FullscreenHidden
        } else if st.cfg.auto_hide_dock {
            DockVisibility::AutoHidden
        } else {
            DockVisibility::Visible
        };
        if st.visibility != next_vis {
            st.visibility = next_vis;
            st.animating = true;
        }
    }
}

unsafe fn render_frame(hwnd: HWND, canvas: &mut LayeredCanvas, timer: &mut FrameTimer) {
    let dt = timer.tick();
    let Some(cell) = DOCK_STATE.get() else {
        return;
    };
    let Ok(mut st) = cell.lock() else {
        return;
    };

    let icon_sz = st.cfg.icon_size.clamp(36, 64) as f32;
    let max_mag = st.cfg.magnification.clamp(1.0, 1.65);
    let pad_x = 16.0;
    let gap = 10.0;
    let count = st.entries.len().max(1);

    let mon = monitor_rect_for_config(&st.cfg, !st.cfg.hide_windows_taskbar);
    let mon_w = (mon.right - mon.left).max(600);
    let mon_h = (mon.bottom - mon.top).max(400);

    // Extra headroom for magnification + tooltip
    let extra_top = (icon_sz * (max_mag - 1.0)) + 34.0;
    let bar_h = icon_sz + 24.0;
    let win_h = (bar_h + extra_top + 12.0).ceil() as i32;

    // Update hover targets
    let hover_x = st.hover_x;
    let hover_y = st.hover_y;
    let mut cur_x = pad_x + 28.0;
    let mut centers = Vec::with_capacity(count);
    for _ in 0..count {
        centers.push(cur_x + icon_sz * 0.5);
        cur_x += icon_sz + gap;
    }
    let bar_w = cur_x - gap + pad_x - 28.0;
    let win_w = ((bar_w + 56.0).ceil() as i32).min(mon_w);

    let mut still_animating = false;
    for (i, e) in st.entries.iter_mut().enumerate() {
        let target = if let (Some(hx), Some(hy)) = (hover_x, hover_y) {
            if hy >= extra_top - 12.0 {
                let dist = (hx - centers[i]).abs();
                let radius = icon_sz * 2.1;
                if dist < radius {
                    let t = (dist / radius) * std::f32::consts::FRAC_PI_2;
                    1.0 + (max_mag - 1.0) * t.cos()
                } else {
                    1.0
                }
            } else {
                1.0
            }
        } else {
            1.0
        };
        e.target_scale = target;
        let next = exp_smooth(e.scale, e.target_scale, 22.0, dt);
        if (next - e.target_scale).abs() > 0.002 {
            still_animating = true;
        }
        e.scale = next;
    }

    // Compute slide offset from explicit DockVisibility state
    let target_hide = match st.visibility {
        DockVisibility::FullscreenHidden | DockVisibility::TrayHidden => 1.0,
        DockVisibility::AutoHidden if hover_x.is_none() => {
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            if pt.y >= mon.bottom - 4 && pt.x >= mon.left && pt.x <= mon.right {
                0.0
            } else {
                1.0
            }
        }
        DockVisibility::AutoHidden | DockVisibility::Visible => 0.0,
    };
    let next_hide = exp_smooth(st.autohide_offset, target_hide, 14.0, dt);
    if (next_hide - target_hide).abs() > 0.003 {
        still_animating = true;
    }
    st.autohide_offset = next_hide;
    st.animating = still_animating;

    let win_x = mon.left + (mon_w - win_w) / 2;
    let hide_px = (st.autohide_offset * (bar_h + 14.0)) as i32;
    let win_y = mon.bottom - win_h - 6 + hide_px;
    let _ = mon_h;

    if canvas.ensure_size(win_w, win_h).is_err() {
        return;
    }

    let dark = st.cfg.theme != "light";
    let (bg_col, border_col, txt_col) = if dark {
        (
            Rgba::new(0.08, 0.09, 0.12, 0.72),
            Rgba::new(1.0, 1.0, 1.0, 0.16),
            Rgba::new(0.96, 0.97, 1.0, 0.96),
        )
    } else {
        (
            Rgba::new(0.95, 0.96, 0.98, 0.78),
            Rgba::new(0.0, 0.0, 0.0, 0.12),
            Rgba::new(0.08, 0.10, 0.14, 0.95),
        )
    };

    canvas.begin_draw();

    // Soft outer shadow + glass pill
    let pill_x = 28.0;
    let pill_y = extra_top;
    canvas.fill_rounded_rect(pill_x - 2.0, pill_y + 2.0, bar_w + 4.0, bar_h + 2.0, 22.0, Rgba::new(0.0, 0.0, 0.0, 0.28));
    canvas.fill_rounded_rect(pill_x, pill_y, bar_w, bar_h, 20.0, bg_col);
    canvas.stroke_rounded_rect(pill_x, pill_y, bar_w, bar_h, 20.0, 1.0, border_col);

    // Draw icons
    let mut hovered_idx: Option<usize> = None;
    let mut best_dist = f32::MAX;
    if let Some(hx) = hover_x {
        for (i, c) in centers.iter().enumerate() {
            let d = (hx - c).abs();
            if d < icon_sz * 0.65 && d < best_dist {
                best_dist = d;
                hovered_idx = Some(i);
            }
        }
    }

    for (i, e) in st.entries.iter().enumerate() {
        let s = e.scale;
        let sz = icon_sz * s;
        let cx = centers[i];
        let ix = cx - sz * 0.5;
        let iy = pill_y + bar_h - 14.0 - sz;

        // Divider before Downloads
        if e.kind == DockEntryKind::Downloads && i > 0 {
            let div_x = cx - icon_sz * 0.5 - gap * 0.5;
            canvas.fill_rounded_rect(div_x, pill_y + 14.0, 1.5, bar_h - 28.0, 1.0, Rgba::new(1.0, 1.0, 1.0, 0.18));
        }

        if let Some(key) = &e.icon_key {
            if let Some((bgra, bw, bh)) = st.icons.get(key) {
                canvas.draw_cached_bitmap(key, bgra, *bw, *bh, ix, iy, sz, sz, 1.0);
            } else {
                draw_fallback_tile(canvas, ix, iy, sz, e.kind, &e.label);
            }
        } else {
            draw_fallback_tile(canvas, ix, iy, sz, e.kind, &e.label);
        }

        if e.is_running {
            let dot_col = if e.is_focused {
                Rgba::new(0.38, 0.65, 1.0, 0.98)
            } else {
                Rgba::new(1.0, 1.0, 1.0, 0.72)
            };
            let dot_w = if e.is_focused { 10.0 } else { 4.5 };
            canvas.fill_rounded_rect(cx - dot_w * 0.5, pill_y + bar_h - 7.5, dot_w, 3.5, 1.75, dot_col);
        }

        if hovered_idx == Some(i) {
            let tw = (e.label.len() as f32 * 7.2 + 20.0).clamp(64.0, 180.0);
            let tx = (cx - tw * 0.5).clamp(4.0, win_w as f32 - tw - 4.0);
            let ty = iy - 28.0;
            canvas.fill_rounded_rect(tx, ty, tw, 22.0, 8.0, Rgba::new(0.08, 0.09, 0.12, 0.90));
            canvas.stroke_rounded_rect(tx, ty, tw, 22.0, 8.0, 1.0, Rgba::new(1.0, 1.0, 1.0, 0.14));
            canvas.draw_text(&e.label, tx + 4.0, ty, tw - 8.0, 22.0, 11.5, 1, 0, txt_col);
        }
    }

    canvas.end_draw_and_present(hwnd, win_x, win_y);
}

fn draw_fallback_tile(canvas: &LayeredCanvas, x: f32, y: f32, sz: f32, kind: DockEntryKind, label: &str) {
    let short: String = label.chars().take(2).collect();
    let (bg, glyph) = match kind {
        DockEntryKind::Downloads => (Rgba::from_u8(37, 99, 235, 0.92), "DL"),
        DockEntryKind::Trash => (Rgba::from_u8(71, 85, 105, 0.92), "TR"),
        DockEntryKind::Settings => (Rgba::from_u8(100, 116, 139, 0.92), "SET"),
        DockEntryKind::App => (Rgba::from_u8(59, 130, 246, 0.88), short.as_str()),
    };
    canvas.fill_rounded_rect(x, y, sz, sz, sz * 0.24, bg);
    canvas.stroke_rounded_rect(x, y, sz, sz, sz * 0.24, 1.0, Rgba::new(1.0, 1.0, 1.0, 0.22));
    canvas.draw_text(glyph, x, y, sz, sz, sz * 0.32, 2, 0, Rgba::new(1.0, 1.0, 1.0, 0.96));
}

fn hit_test_index(lx: f32) -> Option<(usize, DockEntry)> {
    let st = DOCK_STATE.get()?.lock().ok()?;
    let icon_sz = st.cfg.icon_size.clamp(36, 64) as f32;
    let gap = 10.0;
    let mut cur_x = 16.0 + 28.0;
    for (i, e) in st.entries.iter().enumerate() {
        let cx = cur_x + icon_sz * 0.5;
        if (lx - cx).abs() <= (icon_sz + gap) * 0.5 {
            return Some((i, e.clone()));
        }
        cur_x += icon_sz + gap;
    }
    None
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    static CANVAS: OnceLock<Mutex<Option<LayeredCanvas>>> = OnceLock::new();
    static TIMER: OnceLock<Mutex<Option<FrameTimer>>> = OnceLock::new();

    match msg {
        WM_MOUSEMOVE => {
            let lx = (lparam.0 & 0xffff) as i16 as f32;
            let ly = ((lparam.0 >> 16) & 0xffff) as i16 as f32;
            if let Some(cell) = DOCK_STATE.get() {
                if let Ok(mut st) = cell.lock() {
                    st.hover_x = Some(lx);
                    st.hover_y = Some(ly);
                    st.animating = true;
                }
            }
            let mut tme = TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            let _ = TrackMouseEvent(&mut tme);
            let _ = SetTimer(hwnd, TIMER_ANIM, 16, None);
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            if let Some(cell) = DOCK_STATE.get() {
                if let Ok(mut st) = cell.lock() {
                    st.hover_x = None;
                    st.hover_y = None;
                    st.animating = true;
                }
            }
            let _ = SetTimer(hwnd, TIMER_ANIM, 16, None);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let lx = (lparam.0 & 0xffff) as i16 as f32;
            if let Some((_, entry)) = hit_test_index(lx) {
                match entry.kind {
                    DockEntryKind::App => {
                        if let Some(h) = entry.hwnd {
                            dock_win::toggle_window_hwnd(h);
                        } else {
                            let _ = dock_win::launch_path(&entry.path, entry.args.as_deref());
                        }
                    }
                    DockEntryKind::Downloads => {
                        if let Some(dl) = dirs::download_dir() {
                            let _ = dock_win::launch_path("explorer.exe", Some(&dl.to_string_lossy()));
                        }
                    }
                    DockEntryKind::Trash => {
                        let _ = dock_win::launch_path("explorer.exe", Some("shell:RecycleBinFolder"));
                    }
                    DockEntryKind::Settings => {
                        if let Some(cb) = ON_OPEN_SETTINGS.get() {
                            cb();
                        }
                    }
                }
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let hmenu = CreatePopupMenu().unwrap_or_default();
            let _ = AppendMenuW(hmenu, MF_STRING, 1, w!("Anti-Bar Settings"));
            let _ = AppendMenuW(hmenu, MF_STRING, 2, w!("Hide / Show Windows Taskbar"));
            let _ = AppendMenuW(hmenu, MF_STRING, 3, w!("Empty Recycle Bin"));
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
                1 => {
                    if let Some(cb) = ON_OPEN_SETTINGS.get() {
                        cb();
                    }
                }
                2 => {
                    if let Some(cb) = ON_TOGGLE_TASKBAR.get() {
                        cb();
                    }
                }
                3 => {
                    let _ = dock_win::empty_recycle_bin();
                    refresh_entries();
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if !DOCK_SLOT.is_visible() {
                return LRESULT(0);
            }
            if wparam.0 == TIMER_POLL {
                refresh_entries();
            }
            let c_cell = CANVAS.get_or_init(|| Mutex::new(LayeredCanvas::new().ok()));
            let t_cell = TIMER.get_or_init(|| Mutex::new(Some(FrameTimer::new())));
            if let (Ok(mut cg), Ok(mut tg)) = (c_cell.lock(), t_cell.lock()) {
                if let (Some(c), Some(t)) = (cg.as_mut(), tg.as_mut()) {
                    render_frame(hwnd, c, t);
                }
            }
            let keep = DOCK_STATE
                .get()
                .and_then(|m| m.lock().ok())
                .map(|s| s.animating)
                .unwrap_or(false);
            if wparam.0 == TIMER_POLL && keep {
                let _ = SetTimer(hwnd, TIMER_ANIM, 16, None);
            } else if wparam.0 == TIMER_ANIM && !keep {
                let _ = KillTimer(hwnd, TIMER_ANIM);
            }
            LRESULT(0)
        }
        WM_APP_DOCK_CONFIG => {
            let _ = SetTimer(hwnd, TIMER_ANIM, 16, None);
            LRESULT(0)
        }
        WM_DESTROY => {
            DOCK_SLOT.set_destroyed();
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
