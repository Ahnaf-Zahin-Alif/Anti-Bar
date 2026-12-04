#![cfg(windows)]

use crate::config::AppConfig;
use gpui::{hsla, Hsla, RenderImage, Window};
use image::{Frame, RgbaImage};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use smallvec::smallvec;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use windows::core::HSTRING;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowLongPtrW, SetWindowLongPtrW, SetWindowPos, SetWindowTextW, GWL_EXSTYLE,
    HWND_TOPMOST, SWP_HIDEWINDOW, SWP_NOACTIVATE, SWP_NOOWNERZORDER, SWP_SHOWWINDOW,
    WS_EX_APPWINDOW, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST,
};

pub struct OverlayBus {
    cfg: Mutex<AppConfig>,
    cfg_gen: AtomicU64,
    dock_toggle_gen: AtomicU64,
    notch_toggle_gen: AtomicU64,
    dock_visible: AtomicBool,
    notch_visible: AtomicBool,
}

static BUS: OnceLock<OverlayBus> = OnceLock::new();

pub fn init_bus(cfg: AppConfig) -> &'static OverlayBus {
    BUS.get_or_init(|| OverlayBus {
        dock_visible: AtomicBool::new(true),
        notch_visible: AtomicBool::new(cfg.notch_enabled),
        cfg: Mutex::new(cfg),
        cfg_gen: AtomicU64::new(1),
        dock_toggle_gen: AtomicU64::new(0),
        notch_toggle_gen: AtomicU64::new(0),
    })
}

pub fn bus() -> Option<&'static OverlayBus> {
    BUS.get()
}

pub fn push_config(cfg: AppConfig) {
    if let Some(b) = BUS.get() {
        b.notch_visible.store(cfg.notch_enabled, Ordering::Release);
        if let Ok(mut g) = b.cfg.lock() {
            *g = cfg;
        }
        b.cfg_gen.fetch_add(1, Ordering::Release);
    }
}

pub fn read_config_if_newer(last_gen: &mut u64) -> Option<AppConfig> {
    let b = BUS.get()?;
    let cur = b.cfg_gen.load(Ordering::Acquire);
    if cur != *last_gen {
        *last_gen = cur;
        return b.cfg.lock().ok().map(|g| g.clone());
    }
    None
}

pub fn request_toggle_dock() {
    if let Some(b) = BUS.get() {
        b.dock_toggle_gen.fetch_add(1, Ordering::Release);
    }
}

pub fn request_toggle_notch() {
    if let Some(b) = BUS.get() {
        b.notch_toggle_gen.fetch_add(1, Ordering::Release);
    }
}

pub fn consume_dock_toggle(last_gen: &mut u64) -> Option<bool> {
    let b = BUS.get()?;
    let cur = b.dock_toggle_gen.load(Ordering::Acquire);
    if cur != *last_gen {
        *last_gen = cur;
        let next = !b.dock_visible.load(Ordering::Acquire);
        b.dock_visible.store(next, Ordering::Release);
        return Some(next);
    }
    None
}

pub fn consume_notch_toggle(last_gen: &mut u64) -> Option<bool> {
    let b = BUS.get()?;
    let cur = b.notch_toggle_gen.load(Ordering::Acquire);
    if cur != *last_gen {
        *last_gen = cur;
        let next = !b.notch_visible.load(Ordering::Acquire);
        b.notch_visible.store(next, Ordering::Release);
        return Some(next);
    }
    None
}

pub fn hwnd_from_gpui(window: &Window) -> Option<HWND> {
    let h = HasWindowHandle::window_handle(window).ok()?;
    match h.as_raw() {
        RawWindowHandle::Win32(w) => Some(HWND(w.hwnd.get() as *mut _)),
        _ => None,
    }
}

pub fn configure_overlay_hwnd(window: &Window, title: &str) -> Option<HWND> {
    let hwnd = hwnd_from_gpui(window)?;
    unsafe {
        let h_title = HSTRING::from(title);
        let _ = SetWindowTextW(hwnd, &h_title);
        let prev = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let next = (prev & !(WS_EX_APPWINDOW.0 as isize))
            | (WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_NOREDIRECTIONBITMAP).0
                as isize;
        let _ = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next);
        // Disable Windows 11 DWM frame rounding/border so GPUI renders crisp GPU-antialiased edges.
        let do_not_round: u32 = 1; // DWMWCP_DONOTROUND
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &do_not_round as *const u32 as *const _,
            std::mem::size_of::<u32>() as u32,
        );
        let no_border: u32 = 0xFFFFFFFE; // DWMWA_COLOR_NONE
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            &no_border as *const u32 as *const _,
            std::mem::size_of::<u32>() as u32,
        );
    }
    Some(hwnd)
}

pub fn sync_overlay_rect(hwnd: HWND, x: i32, y: i32, w: i32, h: i32, visible: bool) {
    unsafe {
        let mut flags = SWP_NOACTIVATE | SWP_NOOWNERZORDER;
        flags |= if visible { SWP_SHOWWINDOW } else { SWP_HIDEWINDOW };
        let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, w.max(1), h.max(1), flags);
    }
}

pub fn bgra_to_render_image(bgra: &[u8], w: u32, h: u32) -> Option<Arc<RenderImage>> {
    if w == 0 || h == 0 || bgra.len() != (w as usize) * (h as usize) * 4 {
        return None;
    }
    let img = RgbaImage::from_raw(w, h, bgra.to_vec())?;
    Some(Arc::new(RenderImage::new(smallvec![Frame::new(img)])))
}

#[derive(Clone, Copy)]
pub struct GpuiPalette {
    pub bg: Hsla,
    pub border: Hsla,
    pub card: Hsla,
    pub card_hover: Hsla,
    pub fg: Hsla,
    pub muted: Hsla,
    pub accent: Hsla,
    pub radius_dock: f32,
}

pub fn gpui_palette(theme: &str, material: &str) -> GpuiPalette {
    let light = theme == "light";
    let (bg_a, radius_dock) = match material {
        "liquid" => (if light { 0.80 } else { 0.72 }, 24.0),
        "matte" => (if light { 0.94 } else { 0.92 }, 18.0),
        "classic" => (if light { 0.88 } else { 0.86 }, 16.0),
        _ => (if light { 0.86 } else { 0.82 }, 20.0), // frosted
    };
    if light {
        GpuiPalette {
            bg: hsla(220.0 / 360.0, 0.20, 0.96, bg_a),
            border: hsla(220.0 / 360.0, 0.15, 0.08, 0.14),
            card: hsla(220.0 / 360.0, 0.18, 0.08, 0.06),
            card_hover: hsla(220.0 / 360.0, 0.18, 0.08, 0.13),
            fg: hsla(220.0 / 360.0, 0.25, 0.10, 0.96),
            muted: hsla(220.0 / 360.0, 0.12, 0.36, 0.85),
            accent: hsla(214.0 / 360.0, 0.90, 0.54, 0.94),
            radius_dock,
        }
    } else {
        GpuiPalette {
            bg: hsla(222.0 / 360.0, 0.22, 0.09, bg_a),
            border: hsla(0.0, 0.0, 1.0, 0.14),
            card: hsla(0.0, 0.0, 1.0, 0.08),
            card_hover: hsla(0.0, 0.0, 1.0, 0.15),
            fg: hsla(216.0 / 360.0, 0.30, 0.96, 0.97),
            muted: hsla(218.0 / 360.0, 0.18, 0.72, 0.86),
            accent: hsla(214.0 / 360.0, 0.92, 0.60, 0.92),
            radius_dock,
        }
    }
}
