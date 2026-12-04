#![cfg(windows)]

use super::gpui_host::{
    bgra_to_render_image, configure_overlay_hwnd, consume_dock_toggle, gpui_palette,
    read_config_if_newer, sync_overlay_rect,
};
use super::renderer::{decode_png_data_url, exp_smooth, monitor_rect_for_config};
use crate::config::AppConfig;
use crate::dock_win::{self, RunningWindow};
use gpui::{
    div, hsla, img, prelude::*, px, size, App, Bounds, Context, MouseButton, Point, Render,
    RenderImage, Size, Window, WindowBackgroundAppearance, WindowBounds, WindowKind,
    WindowOptions,
};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows::core::w;
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, SetForegroundWindow, TrackPopupMenu,
    MF_STRING, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD,
};

#[derive(Clone)]
struct DockEntry {
    id: String,
    label: String,
    path: String,
    args: Option<String>,
    hwnd: Option<isize>,
    is_running: bool,
    is_focused: bool,
    icon_key: Option<String>,
    scale: f32,
    target_scale: f32,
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
    icons: HashMap<String, Arc<RenderImage>>,
    hover_x: Option<f32>,
    hover_y: Option<f32>,
    hovered_idx: Option<usize>,
    autohide_offset: f32,
    visibility: DockVisibility,
    animating: bool,
    last_rect: (i32, i32, i32, i32, bool),
    last_poll: Instant,
    cfg_gen: u64,
    toggle_gen: u64,
    hwnd: Option<HWND>,
}

unsafe impl Send for DockState {}

static DOCK_STATE: OnceLock<Mutex<DockState>> = OnceLock::new();
static ON_OPEN_SETTINGS: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();
static ON_TOGGLE_TASKBAR: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

fn norm_app_token(s: &str) -> String {
    let clean = s
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(s)
        .to_ascii_lowercase();
    let no_ext = clean
        .strip_suffix(".exe")
        .or_else(|| clean.strip_suffix(".lnk"))
        .unwrap_or(&clean);
    no_ext
        .replace("windows", "")
        .replace("microsoft", "")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect()
}

fn pinned_matches_window(p: &crate::config::PinnedApp, rw: &RunningWindow) -> bool {
    let p_exe = p
        .path
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(&p.path)
        .to_ascii_lowercase();
    let r_exe = rw.exe_name.to_ascii_lowercase();
    if r_exe == p_exe || rw.exe_path.eq_ignore_ascii_case(&p.path) {
        return true;
    }
    let pt = norm_app_token(&p.name);
    let rt = norm_app_token(&rw.exe_name);
    !pt.is_empty()
        && !rt.is_empty()
        && (pt == rt || norm_app_token(&p.path) == rt || (rt.len() >= 4 && pt.ends_with(&rt)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_matches_uwp_and_localized_explorer() {
        let terminal_pin = crate::config::PinnedApp {
            id: "tb:terminal".into(),
            name: "Terminal".into(),
            path: "C:\\Users\\a\\TaskBar\\Terminal.lnk".into(),
            args: None,
            icon_data_url: None,
        };
        let terminal_win = RunningWindow {
            hwnd: 1,
            title: "PowerShell".into(),
            exe_path: "C:\\Program Files\\WindowsApps\\...\\WindowsTerminal.exe".into(),
            exe_name: "WindowsTerminal.exe".into(),
            is_focused: true,
            is_minimized: false,
            icon_data_url: None,
        };
        assert!(pinned_matches_window(&terminal_pin, &terminal_win));

        let explorer_pin = crate::config::PinnedApp {
            id: "tb:explorer".into(),
            name: "Explorador de archivos".into(),
            path: "C:\\Windows\\explorer.exe".into(),
            args: None,
            icon_data_url: None,
        };
        let explorer_win = RunningWindow {
            hwnd: 2,
            title: "Explorador".into(),
            exe_path: "C:\\Windows\\explorer.exe".into(),
            exe_name: "explorer.exe".into(),
            is_focused: false,
            is_minimized: false,
            icon_data_url: None,
        };
        assert!(pinned_matches_window(&explorer_pin, &explorer_win));
    }

    #[test]
    fn dock_divider_and_centers_offset() {
        let mk = |id: &str| DockEntry {
            id: id.into(),
            label: id.into(),
            path: String::new(),
            args: None,
            hwnd: None,
            is_running: id.starts_with("run:"),
            is_focused: false,
            icon_key: None,
            scale: 1.0,
            target_scale: 1.0,
        };
        let entries = vec![mk("pin:1"), mk("pin:2"), mk("run:3")];
        assert_eq!(dock_divider_index(&entries, true), Some(2));
        assert_eq!(dock_divider_index(&entries, false), None);
        let c_div = dock_icon_centers(3, 48.0, 10.0, Some(2));
        let c_plain = dock_icon_centers(3, 48.0, 10.0, None);
        assert_eq!(c_div[0], c_plain[0]);
        assert_eq!(c_div[1], c_plain[1]);
        assert!((c_div[2] - (c_plain[2] + DIVIDER_EXTRA)).abs() < 0.01);
    }
}

const DIVIDER_EXTRA: f32 = 12.0;

fn dock_divider_index(entries: &[DockEntry], enabled: bool) -> Option<usize> {
    if !enabled {
        return None;
    }
    entries
        .windows(2)
        .position(|w| !w[0].id.starts_with("run:") && w[1].id.starts_with("run:"))
        .map(|i| i + 1)
}

fn dock_icon_centers(count: usize, icon_sz: f32, gap: f32, div_idx: Option<usize>) -> Vec<f32> {
    let mut cur_x = 16.0 + 28.0;
    let mut centers = Vec::with_capacity(count);
    for i in 0..count {
        if div_idx == Some(i) {
            cur_x += DIVIDER_EXTRA;
        }
        centers.push(cur_x + icon_sz * 0.5);
        cur_x += icon_sz + gap;
    }
    centers
}

struct DockLayout {
    icon_sz: f32,
    max_mag: f32,
    pad_x: f32,
    gap: f32,
    extra_top: f32,
    bar_h: f32,
    win_w: i32,
    win_h: i32,
    mon: RECT,
    win_x: i32,
}

fn compute_dock_layout(st: &DockState) -> DockLayout {
    let icon_sz = st.cfg.icon_size.clamp(36, 64) as f32;
    let max_mag = st.cfg.magnification.clamp(1.0, 1.65);
    let pad_x = 16.0;
    let gap = 10.0;
    let count = st.entries.len().max(1);
    let mon = monitor_rect_for_config(&st.cfg, !st.cfg.hide_windows_taskbar);
    let mon_w = (mon.right - mon.left).max(600);
    let extra_top = (icon_sz * (max_mag - 1.0)) + 34.0;
    let bar_h = icon_sz + 24.0;
    let clock_w = if st.cfg.use_12_hour_clock { 74.0 } else { 56.0 };
    let clock_extra = if st.cfg.show_dock_clock {
        clock_w + 8.0 + gap
    } else {
        0.0
    };
    let div_extra = if dock_divider_index(&st.entries, st.cfg.show_dock_separator).is_some() {
        DIVIDER_EXTRA
    } else {
        0.0
    };
    let util_extra = if st.cfg.show_dock_utilities {
        DIVIDER_EXTRA + 2.0 * (icon_sz + gap)
    } else {
        0.0
    };
    let bar_w =
        pad_x * 2.0 + count as f32 * icon_sz + (count - 1) as f32 * gap + div_extra + util_extra + clock_extra;
    let win_w = ((bar_w + 56.0).ceil() as i32).min(mon_w);
    let win_h = (bar_h + extra_top + 12.0).ceil() as i32;
    let win_x = mon.left + (mon_w - win_w) / 2;
    DockLayout {
        icon_sz,
        max_mag,
        pad_x,
        gap,
        extra_top,
        bar_h,
        win_w,
        win_h,
        mon,
        win_x,
    }
}

fn target_hide_for(st: &DockState, layout: &DockLayout) -> f32 {
    match st.visibility {
        DockVisibility::FullscreenHidden | DockVisibility::TrayHidden => 1.0,
        DockVisibility::AutoHidden => {
            if st.hover_x.is_some() {
                return 0.0;
            }
            let mut pt = POINT::default();
            unsafe {
                let _ = GetCursorPos(&mut pt);
            }
            let in_x = pt.x >= layout.win_x - 20 && pt.x <= layout.win_x + layout.win_w + 20;
            if !in_x {
                return 1.0;
            }
            let peeking_now = st.autohide_offset < 0.85;
            let trigger_top = if peeking_now {
                layout.mon.bottom - (layout.bar_h as i32 + 28)
            } else {
                layout.mon.bottom - 6
            };
            if pt.y >= trigger_top && pt.y <= layout.mon.bottom {
                0.0
            } else {
                1.0
            }
        }
        DockVisibility::Visible => 0.0,
    }
}

fn refresh_entries() {
    let running: Vec<RunningWindow> = dock_win::enumerate_running_windows();
    let tb_pinned = dock_win::read_windows_taskbar_pinned();
    let fs_active = dock_win::is_fullscreen_active();
    let Some(cell) = DOCK_STATE.get() else {
        return;
    };
    let Ok(mut st) = cell.lock() else {
        return;
    };

    // Merge user-managed custom pinned apps from Settings + Taskbar pins (deduped by path).
    let mut pinned = st.cfg.pinned_apps.clone();
    for tb in tb_pinned {
        if !pinned.iter().any(|p| p.path.eq_ignore_ascii_case(&tb.path)) {
            pinned.push(tb);
        }
    }

    let prev_scales: HashMap<String, f32> =
        st.entries.iter().map(|e| (e.id.clone(), e.scale)).collect();

    let mut next = Vec::new();
    let mut used_hwnds = HashSet::new();
    let mut active_icon_keys = HashSet::new();

    for p in &pinned {
        let matched = running.iter().find(|r| pinned_matches_window(p, r));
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
                if let Some((bgra, w, h)) = decode_png_data_url(&u) {
                    if let Some(img) = bgra_to_render_image(&bgra, w, h) {
                        st.icons.insert(key.clone(), img);
                    }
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
                if let Some((bgra, w, h)) = decode_png_data_url(u) {
                    if let Some(img) = bgra_to_render_image(&bgra, w, h) {
                        st.icons.insert(key.clone(), img);
                    }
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
            id,
            label: rw.title.clone(),
            path: rw.exe_path.clone(),
            args: None,
            hwnd: Some(rw.hwnd),
            is_running: true,
            is_focused: rw.is_focused,
            icon_key,
            scale: *prev_scales.get(&format!("run:{}", rw.hwnd)).unwrap_or(&1.0),
            target_scale: 1.0,
        });
    }

    st.icons.retain(|k, _| active_icon_keys.contains(k));
    st.entries = next;
    if st.visibility != DockVisibility::TrayHidden {
        let next_vis = if st.cfg.hide_in_fullscreen && fs_active {
            DockVisibility::FullscreenHidden
        } else if st.cfg.auto_hide_dock {
            DockVisibility::AutoHidden
        } else {
            DockVisibility::Visible
        };
        if next_vis != st.visibility {
            st.visibility = next_vis;
            st.animating = true;
        }
    }
    st.last_poll = Instant::now();
}

fn open_context_menu(hwnd: HWND) {
    unsafe {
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
    }
}

pub struct GpuiDockView {
    last_frame: Instant,
}

impl GpuiDockView {
    fn step_state(&mut self, window: &mut Window) {
        let now = Instant::now();
        let dt = (now - self.last_frame).as_secs_f32().clamp(0.001, 0.05);
        self.last_frame = now;

        let Some(cell) = DOCK_STATE.get() else {
            return;
        };
        let mut need_refresh = false;
        let mut rect_update: Option<(HWND, i32, i32, i32, i32, bool)> = None;

        if let Ok(mut st) = cell.lock() {
            if let Some(next_vis) = consume_dock_toggle(&mut st.toggle_gen) {
                st.visibility = if next_vis {
                    DockVisibility::Visible
                } else {
                    DockVisibility::TrayHidden
                };
                st.animating = true;
            }
            if let Some(new_cfg) = read_config_if_newer(&mut st.cfg_gen) {
                st.cfg = new_cfg;
                need_refresh = true;
                st.animating = true;
            }
            if st.last_poll.elapsed() > Duration::from_millis(650) {
                need_refresh = true;
            }

            let layout = compute_dock_layout(&st);
            let count = st.entries.len().max(1);
            let div_idx = dock_divider_index(&st.entries, st.cfg.show_dock_separator);
            let centers = dock_icon_centers(count, layout.icon_sz, layout.gap, div_idx);
            let hover_x = st.hover_x;
            let hover_y = st.hover_y;
            let mut hovered_idx = None;
            let mut best_dist = f32::MAX;
            if let Some(hx) = hover_x {
                for (i, c) in centers.iter().enumerate() {
                    let d = (hx - c).abs();
                    if d < layout.icon_sz * 0.65 && d < best_dist {
                        best_dist = d;
                        hovered_idx = Some(i);
                    }
                }
            }
            st.hovered_idx = hovered_idx;

            let mut anim = false;
            for (i, e) in st.entries.iter_mut().enumerate() {
                let target = if let (Some(hx), Some(hy)) = (hover_x, hover_y) {
                    if hy >= layout.extra_top - 12.0 {
                        let dist = (hx - centers[i]).abs();
                        let radius = layout.icon_sz * 2.1;
                        if dist < radius {
                            let t = (dist / radius) * std::f32::consts::FRAC_PI_2;
                            1.0 + (layout.max_mag - 1.0) * t.cos()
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
                let nxt = exp_smooth(e.scale, target, 22.0, dt);
                if (nxt - target).abs() > 0.002 {
                    anim = true;
                }
                e.scale = nxt;
            }

            let target_hide = target_hide_for(&st, &layout);
            let next_hide = exp_smooth(st.autohide_offset, target_hide, 14.0, dt);
            if (next_hide - target_hide).abs() > 0.003 {
                anim = true;
            }
            st.autohide_offset = next_hide;
            st.animating = anim;

            let hide_px = (st.autohide_offset * (layout.bar_h + 14.0)) as i32;
            let win_y = layout.mon.bottom - layout.win_h - 6 + hide_px;
            let vis = st.visibility != DockVisibility::TrayHidden
                && (st.autohide_offset < 0.99 || st.visibility == DockVisibility::AutoHidden);
            let next_rect = (layout.win_x, win_y, layout.win_w, layout.win_h, vis);
            if next_rect != st.last_rect {
                st.last_rect = next_rect;
                if let Some(hwnd) = st.hwnd {
                    rect_update = Some((hwnd, layout.win_x, win_y, layout.win_w, layout.win_h, vis));
                }
            }
        }

        if need_refresh {
            refresh_entries();
        }
        if let Some((hwnd, x, y, w, h, vis)) = rect_update {
            let scale = window.scale_factor().max(1.0);
            window.resize(size(px(w as f32 / scale), px(h as f32 / scale)));
            sync_overlay_rect(hwnd, x, y, w, h, vis);
        }
    }
}

impl Render for GpuiDockView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.step_state(window);

        let Some(cell) = DOCK_STATE.get() else {
            return div().size_full().into_any_element();
        };
        let Ok(st) = cell.lock() else {
            return div().size_full().into_any_element();
        };

        let layout = compute_dock_layout(&st);
        let pal = gpui_palette(&st.cfg.theme, &st.cfg.glass_material);
        let div_idx = dock_divider_index(&st.entries, st.cfg.show_dock_separator);
        let scale_f = window.scale_factor().max(1.0);
        let bar_h = layout.bar_h / scale_f;
        let icon_sz_base = layout.icon_sz / scale_f;
        let gap = layout.gap / scale_f;
        let pad_x = layout.pad_x / scale_f;
        let radius = pal.radius_dock / scale_f;

        let mut pill = div()
            .flex()
            .flex_row()
            .items_end()
            .gap(px(gap))
            .px(px(pad_x))
            .pb(px(12.0 / scale_f))
            .h(px(bar_h))
            .rounded(px(radius))
            .bg(pal.bg)
            .border_1()
            .border_color(pal.border)
            .shadow_lg()
            .on_mouse_down(MouseButton::Right, |_, _, _| {
                if let Some(h) = DOCK_STATE.get().and_then(|c| c.lock().ok()).and_then(|s| s.hwnd) {
                    open_context_menu(h);
                }
            });

        for (i, e) in st.entries.iter().enumerate() {
            if div_idx == Some(i) {
                pill = pill.child(
                    div()
                        .w(px(1.5))
                        .h(px((layout.bar_h - 32.0) / scale_f))
                        .mb(px(4.0 / scale_f))
                        .rounded(px(1.0))
                        .bg(pal.border),
                );
            }

            let sz = icon_sz_base * e.scale;
            let entry_hwnd = e.hwnd;
            let entry_path = e.path.clone();
            let entry_args = e.args.clone();
            let is_hovered = st.hovered_idx == Some(i);

            let mut item = div()
                .relative()
                .flex()
                .flex_col()
                .items_center()
                .justify_end()
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, move |_, _, _| {
                    if let Some(h) = entry_hwnd {
                        dock_win::toggle_window_hwnd(h);
                    } else if !entry_path.is_empty() {
                        let _ = dock_win::launch_path(&entry_path, entry_args.as_deref());
                    }
                });

            if is_hovered {
                item = item.child(
                    div()
                        .absolute()
                        .top(px(-28.0 / scale_f))
                        .px(px(8.0))
                        .py(px(2.0))
                        .rounded(px(7.0))
                        .bg(pal.bg)
                        .border_1()
                        .border_color(pal.border)
                        .text_xs()
                        .text_color(pal.fg)
                        .whitespace_nowrap()
                        .child(e.label.clone()),
                );
            }

            let icon_box = if let Some(key) = &e.icon_key {
                if let Some(rimg) = st.icons.get(key) {
                    let img_el = img(rimg.clone()).size(px(sz * 0.82)).rounded(px(sz * 0.18));
                    match st.cfg.icon_style.as_str() {
                        "squircle" => div()
                            .size(px(sz))
                            .rounded(px(sz * 0.24))
                            .bg(pal.card)
                            .border_1()
                            .border_color(pal.border)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(img_el),
                        _ => div()
                            .size(px(sz))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(img(rimg.clone()).size(px(sz)).rounded(px(sz * 0.20))),
                    }
                } else {
                    fallback_tile(sz, &e.label)
                }
            } else {
                fallback_tile(sz, &e.label)
            };

            item = item.child(icon_box);

            if e.is_running {
                let dot_col = if e.is_focused {
                    hsla(214.0 / 360.0, 0.92, 0.62, 0.98)
                } else {
                    pal.muted
                };
                item = item.child(
                    div()
                        .mt(px(3.0 / scale_f))
                        .w(px(if e.is_focused { 11.0 } else { 5.0 }))
                        .h(px(3.5))
                        .rounded(px(2.0))
                        .bg(dot_col),
                );
            } else {
                item = item.child(div().h(px(6.5 / scale_f)));
            }

            pill = pill.child(item);
        }

        if st.cfg.show_dock_utilities {
            pill = pill.child(
                div()
                    .w(px(1.5))
                    .h(px((layout.bar_h - 32.0) / scale_f))
                    .mb(px(4.0 / scale_f))
                    .rounded(px(1.0))
                    .bg(pal.border),
            );
            let dl_path = std::env::var("USERPROFILE")
                .map(|p| format!("{}\\Downloads", p))
                .unwrap_or_else(|_| "C:\\".into());
            pill = pill.child(utility_tile(
                icon_sz_base,
                "DL",
                hsla(210.0 / 360.0, 0.85, 0.56, 0.85),
                pal.border,
                pal.fg,
                move || {
                    let _ = dock_win::launch_path(&dl_path, None);
                },
            ));
            pill = pill.child(utility_tile(
                icon_sz_base,
                "Bin",
                hsla(220.0 / 360.0, 0.16, 0.42, 0.80),
                pal.border,
                pal.fg,
                || {
                    let _ = dock_win::launch_path("shell:RecycleBinFolder", None);
                },
            ));
        }

        if st.cfg.show_dock_clock {
            let lt = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
            let clock_str = crate::prayer::format_minutes(
                (lt.wHour as i32) * 60 + lt.wMinute as i32,
                st.cfg.use_12_hour_clock,
            );
            let cw = if st.cfg.use_12_hour_clock { 74.0 } else { 56.0 } / scale_f;
            pill = pill
                .child(
                    div()
                        .w(px(1.5))
                        .h(px((layout.bar_h - 32.0) / scale_f))
                        .mb(px(4.0 / scale_f))
                        .rounded(px(1.0))
                        .bg(pal.border),
                )
                .child(
                    div()
                        .w(px(cw))
                        .h(px((layout.bar_h - 24.0) / scale_f))
                        .rounded(px(10.0))
                        .bg(pal.card)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_xs()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(pal.fg)
                        .child(clock_str),
                );
        }

        div()
            .id("dock-root")
            .size_full()
            .bg(gpui::transparent_black())
            .flex()
            .flex_col()
            .justify_end()
            .items_center()
            .pb(px(4.0))
            .on_mouse_move(cx.listener(move |_, ev: &gpui::MouseMoveEvent, _, cx| {
                if let Some(cell) = DOCK_STATE.get() {
                    if let Ok(mut st) = cell.lock() {
                        st.hover_x = Some(f32::from(ev.position.x) * scale_f);
                        st.hover_y = Some(f32::from(ev.position.y) * scale_f);
                        st.animating = true;
                    }
                }
                cx.notify();
            }))
            .on_hover(cx.listener(|_, hovered: &bool, _, cx| {
                if !*hovered {
                    if let Some(cell) = DOCK_STATE.get() {
                        if let Ok(mut st) = cell.lock() {
                            st.hover_x = None;
                            st.hover_y = None;
                            st.hovered_idx = None;
                            st.animating = true;
                        }
                    }
                    cx.notify();
                }
            }))
            .child(pill)
            .into_any_element()
    }
}

fn fallback_tile(sz: f32, label: &str) -> gpui::Div {
    let short: String = label.chars().take(2).collect();
    div()
        .size(px(sz))
        .rounded(px(sz * 0.24))
        .bg(hsla(215.0 / 360.0, 0.85, 0.56, 0.90))
        .border_1()
        .border_color(hsla(0.0, 0.0, 1.0, 0.22))
        .flex()
        .items_center()
        .justify_center()
        .text_xs()
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(gpui::white())
        .child(short)
}

fn utility_tile(
    sz: f32,
    tag: &'static str,
    bg: gpui::Hsla,
    border: gpui::Hsla,
    fg: gpui::Hsla,
    on_click: impl Fn() + 'static,
) -> gpui::Div {
    div()
        .size(px(sz * 0.86))
        .mb(px(6.5))
        .rounded(px(sz * 0.22))
        .bg(bg)
        .border_1()
        .border_color(border)
        .cursor_pointer()
        .flex()
        .items_center()
        .justify_center()
        .text_xs()
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(fg)
        .on_mouse_down(MouseButton::Left, move |_, _, _| {
            on_click();
        })
        .child(tag)
}

pub fn open_gpui_dock(
    cx: &mut App,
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
            hover_x: None,
            hover_y: None,
            hovered_idx: None,
            autohide_offset: 0.0,
            visibility: DockVisibility::Visible,
            animating: true,
            last_rect: (0, 0, 0, 0, false),
            last_poll: Instant::now() - Duration::from_secs(5),
            cfg_gen: 0,
            toggle_gen: 0,
            hwnd: None,
        })
    });
    refresh_entries();

    let (x, y, w, h) = DOCK_STATE
        .get()
        .and_then(|c| c.lock().ok())
        .map(|st| {
            let l = compute_dock_layout(&st);
            (l.win_x, l.mon.bottom - l.win_h - 6, l.win_w, l.win_h)
        })
        .unwrap_or((400, 900, 600, 120));

    let opts = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            Point::new(px(x as f32), px(y as f32)),
            Size::new(px(w as f32), px(h as f32)),
        ))),
        titlebar: None,
        window_background: WindowBackgroundAppearance::Transparent,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        ..Default::default()
    };

    if let Ok(handle) = cx.open_window(opts, |window, cx| {
        if let Some(hwnd) = configure_overlay_hwnd(window, "Anti-Bar Dock") {
            if let Some(cell) = DOCK_STATE.get() {
                if let Ok(mut st) = cell.lock() {
                    st.hwnd = Some(hwnd);
                    st.last_rect = (x, y, w, h, true);
                }
            }
            sync_overlay_rect(hwnd, x, y, w, h, true);
        }
        cx.new(|_| GpuiDockView {
            last_frame: Instant::now(),
        })
    }) {
        let win_entity = handle.entity(cx).ok();
        cx.spawn(async move |cx| {
            let _ = win_entity;
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(32))
                    .await;
                let _ = handle.update(cx, |_, _, cx| cx.notify());
            }
        })
        .detach();
    }
}
