#![cfg(windows)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Mutex;
use windows::core::{w, HSTRING};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_PIXEL_FORMAT, D2D_RECT_F, D2D_SIZE_U,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1Bitmap, ID2D1DCRenderTarget, ID2D1Factory, ID2D1SolidColorBrush,
    D2D1_BITMAP_PROPERTIES, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_FEATURE_LEVEL_DEFAULT, D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT,
    D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_BOLD,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, EnumDisplayMonitors,
    GetMonitorInfoW, MonitorFromPoint, SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ, HMONITOR,
    MONITORINFO, MONITORINFOEXW, MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, PostMessageW, ShowWindow, UpdateLayeredWindow, SHOW_WINDOW_CMD, SW_HIDE,
    ULW_ALPHA,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowLifecycle {
    Uninitialized,
    Creating,
    Hidden(isize),
    Visible(isize),
}

pub struct WindowSlot(Mutex<WindowLifecycle>);

impl WindowSlot {
    pub const fn new() -> Self {
        Self(Mutex::new(WindowLifecycle::Uninitialized))
    }

    pub fn try_begin_create(&self) -> bool {
        let mut g = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if *g == WindowLifecycle::Uninitialized {
            *g = WindowLifecycle::Creating;
            true
        } else {
            false
        }
    }

    pub fn set_created(&self, hwnd: HWND, visible: bool) {
        let mut g = self.0.lock().unwrap_or_else(|e| e.into_inner());
        *g = if visible {
            WindowLifecycle::Visible(hwnd.0 as isize)
        } else {
            WindowLifecycle::Hidden(hwnd.0 as isize)
        };
    }

    pub fn set_destroyed(&self) {
        let mut g = self.0.lock().unwrap_or_else(|e| e.into_inner());
        *g = WindowLifecycle::Uninitialized;
    }

    pub fn is_visible(&self) -> bool {
        matches!(
            *self.0.lock().unwrap_or_else(|e| e.into_inner()),
            WindowLifecycle::Visible(_)
        )
    }

    pub fn set_visible(&self, visible: bool, show_cmd: SHOW_WINDOW_CMD) {
        let raw = {
            let mut g = self.0.lock().unwrap_or_else(|e| e.into_inner());
            let raw = match *g {
                WindowLifecycle::Uninitialized | WindowLifecycle::Creating => return,
                WindowLifecycle::Hidden(h) | WindowLifecycle::Visible(h) => h,
            };
            *g = if visible {
                WindowLifecycle::Visible(raw)
            } else {
                WindowLifecycle::Hidden(raw)
            };
            raw
        };
        unsafe {
            let _ = ShowWindow(HWND(raw as *mut _), if visible { show_cmd } else { SW_HIDE });
        }
    }

    pub fn post(&self, msg: u32) {
        let raw = match *self.0.lock().unwrap_or_else(|e| e.into_inner()) {
            WindowLifecycle::Uninitialized | WindowLifecycle::Creating => return,
            WindowLifecycle::Hidden(h) | WindowLifecycle::Visible(h) => h,
        };
        unsafe {
            let _ = PostMessageW(HWND(raw as *mut _), msg, WPARAM(0), LPARAM(0));
        }
    }
}

pub fn monitor_rect_for_config(cfg: &crate::config::AppConfig, use_work_area: bool) -> RECT {
    unsafe extern "system" fn enum_proc(
        hmon: HMONITOR,
        _hdc: HDC,
        _rc: *mut RECT,
        lparam: LPARAM,
    ) -> windows::Win32::Foundation::BOOL {
        let list = &mut *(lparam.0 as *mut Vec<(String, RECT, RECT)>);
        let mut mix = MONITORINFOEXW::default();
        mix.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(hmon, &mut mix as *mut MONITORINFOEXW as *mut MONITORINFO).as_bool() {
            let end = mix.szDevice.iter().position(|&c| c == 0).unwrap_or(mix.szDevice.len());
            let name = String::from_utf16_lossy(&mix.szDevice[..end]);
            list.push((name, mix.monitorInfo.rcMonitor, mix.monitorInfo.rcWork));
        }
        windows::Win32::Foundation::BOOL(1)
    }
    unsafe {
        if cfg.monitor_mode == "custom" && !cfg.monitor_name.is_empty() {
            let mut list: Vec<(String, RECT, RECT)> = Vec::new();
            let _ = EnumDisplayMonitors(
                None,
                None,
                Some(enum_proc),
                windows::Win32::Foundation::LPARAM(&mut list as *mut _ as isize),
            );
            if let Some((_, mon, work)) = list
                .into_iter()
                .find(|(n, _, _)| n.eq_ignore_ascii_case(&cfg.monitor_name))
            {
                return if use_work_area { work } else { mon };
            }
        }
        let mut pt = POINT { x: 0, y: 0 };
        if cfg.monitor_mode == "cursor" {
            let _ = GetCursorPos(&mut pt);
        }
        let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut mi).as_bool() {
            if use_work_area { mi.rcWork } else { mi.rcMonitor }
        } else {
            RECT { left: 0, top: 0, right: 1920, bottom: 1080 }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Rgba {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Rgba {
    pub const fn new(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self { r, g, b, a }
    }

    pub fn from_u8(r: u8, g: u8, b: u8, a: f32) -> Self {
        Self {
            r: r as f32 / 255.0,
            g: g as f32 / 255.0,
            b: b as f32 / 255.0,
            a,
        }
    }

    pub fn to_d2d(self) -> D2D1_COLOR_F {
        D2D1_COLOR_F {
            r: self.r,
            g: self.g,
            b: self.b,
            a: self.a,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct SurfacePalette {
    pub bg: Rgba,
    pub border: Rgba,
    pub fg: Rgba,
    pub muted: Rgba,
    pub card: Rgba,
    pub accent: Rgba,
    pub radius_dock: f32,
}

pub fn surface_palette(theme: &str, material: &str) -> SurfacePalette {
    let dark = theme != "light";
    let (alpha, radius_dock, border_alpha) = match material {
        "liquid" => (0.68, 20.0, if dark { 0.30 } else { 0.22 }),
        "matte" => (0.95, 20.0, 0.14),
        "classic" => (0.88, 14.0, 0.16),
        _ => (0.78, 20.0, if dark { 0.16 } else { 0.14 }), // frosted
    };
    if dark {
        SurfacePalette {
            bg: Rgba::new(0.07, 0.08, 0.11, alpha),
            border: Rgba::new(1.0, 1.0, 1.0, border_alpha),
            fg: Rgba::new(0.96, 0.97, 1.0, 0.96),
            muted: Rgba::new(0.72, 0.78, 0.88, 0.86),
            card: Rgba::new(1.0, 1.0, 1.0, 0.08),
            accent: Rgba::new(0.24, 0.52, 0.96, 0.38),
            radius_dock,
        }
    } else {
        SurfacePalette {
            bg: Rgba::new(0.95, 0.96, 0.98, (alpha + 0.08).min(0.97)),
            border: Rgba::new(0.06, 0.09, 0.16, border_alpha),
            fg: Rgba::new(0.06, 0.09, 0.16, 0.95),
            muted: Rgba::new(0.28, 0.34, 0.44, 0.88),
            card: Rgba::new(0.06, 0.09, 0.16, 0.07),
            accent: Rgba::new(0.14, 0.46, 0.92, 0.26),
            radius_dock,
        }
    }
}

pub fn exp_smooth(current: f32, target: f32, speed: f32, dt: f32) -> f32 {
    current + (target - current) * (1.0 - (-speed * dt).exp())
}

pub struct FrameTimer {
    freq: i64,
    last: i64,
}

impl FrameTimer {
    pub fn new() -> Self {
        let mut freq = 1i64;
        let mut now = 0i64;
        unsafe {
            let _ = QueryPerformanceFrequency(&mut freq);
            let _ = QueryPerformanceCounter(&mut now);
        }
        Self {
            freq: freq.max(1),
            last: now,
        }
    }

    pub fn tick(&mut self) -> f32 {
        let mut now = 0i64;
        unsafe {
            let _ = QueryPerformanceCounter(&mut now);
        }
        let dt = ((now - self.last) as f64 / self.freq as f64) as f32;
        self.last = now;
        dt.clamp(0.001, 0.05)
    }
}

pub struct LayeredCanvas {
    pub width: i32,
    pub height: i32,
    hdc: HDC,
    hbmp: HBITMAP,
    old_obj: HGDIOBJ,
    d2d_factory: ID2D1Factory,
    dwrite_factory: IDWriteFactory,
    dc_target: ID2D1DCRenderTarget,
    brush: ID2D1SolidColorBrush,
    text_formats: RefCell<HashMap<(u32, u8, i8), IDWriteTextFormat>>,
    bitmaps: RefCell<HashMap<String, ID2D1Bitmap>>,
}

unsafe impl Send for LayeredCanvas {}

impl LayeredCanvas {
    pub fn new() -> windows::core::Result<Self> {
        unsafe {
            let d2d_factory: ID2D1Factory =
                D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dwrite_factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;

            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            let dc_target = d2d_factory.CreateDCRenderTarget(&props)?;
            let brush = dc_target.CreateSolidColorBrush(&D2D1_COLOR_F::default(), None)?;
            let hdc = CreateCompatibleDC(None);

            Ok(Self {
                width: 0,
                height: 0,
                hdc,
                hbmp: HBITMAP::default(),
                old_obj: HGDIOBJ::default(),
                d2d_factory,
                dwrite_factory,
                dc_target,
                brush,
                text_formats: RefCell::new(HashMap::new()),
                bitmaps: RefCell::new(HashMap::new()),
            })
        }
    }

    pub fn ensure_size(&mut self, w: i32, h: i32) -> windows::core::Result<()> {
        let w = w.max(1);
        let h = h.max(1);
        if self.width == w && self.height == h && !self.hbmp.is_invalid() {
            return Ok(());
        }
        unsafe {
            if !self.old_obj.is_invalid() {
                SelectObject(self.hdc, self.old_obj);
                self.old_obj = HGDIOBJ::default();
            }
            if !self.hbmp.is_invalid() {
                let _ = DeleteObject(self.hbmp);
                self.hbmp = HBITMAP::default();
            }

            let bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h, // top-down
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let hbmp = CreateDIBSection(self.hdc, &bi, DIB_RGB_COLORS, &mut bits, None, 0)?;
            self.old_obj = SelectObject(self.hdc, hbmp);
            self.hbmp = hbmp;
            self.width = w;
            self.height = h;

            let rc = RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            };
            self.dc_target.BindDC(self.hdc, &rc)?;
        }
        Ok(())
    }

    pub fn begin_draw(&self) {
        unsafe {
            self.dc_target.BeginDraw();
            self.dc_target.Clear(Some(&D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }));
        }
    }

    pub fn end_draw_and_present(&self, hwnd: HWND, x: i32, y: i32) {
        unsafe {
            let _ = self.dc_target.EndDraw(None, None);
            let dst_pt = POINT { x, y };
            let size = SIZE {
                cx: self.width,
                cy: self.height,
            };
            let src_pt = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let _ = UpdateLayeredWindow(
                hwnd,
                None,
                Some(&dst_pt),
                Some(&size),
                self.hdc,
                Some(&src_pt),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
        }
    }

    pub fn fill_rounded_rect(&self, x: f32, y: f32, w: f32, h: f32, radius: f32, color: Rgba) {
        unsafe {
            self.brush.SetColor(&color.to_d2d());
            let rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: x,
                    top: y,
                    right: x + w,
                    bottom: y + h,
                },
                radiusX: radius,
                radiusY: radius,
            };
            self.dc_target.FillRoundedRectangle(&rr, &self.brush);
        }
    }

    pub fn stroke_rounded_rect(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        stroke_w: f32,
        color: Rgba,
    ) {
        unsafe {
            self.brush.SetColor(&color.to_d2d());
            let rr = D2D1_ROUNDED_RECT {
                rect: D2D_RECT_F {
                    left: x,
                    top: y,
                    right: x + w,
                    bottom: y + h,
                },
                radiusX: radius,
                radiusY: radius,
            };
            self.dc_target
                .DrawRoundedRectangle(&rr, &self.brush, stroke_w, None);
        }
    }

    pub fn fill_ellipse(&self, cx: f32, cy: f32, rx: f32, ry: f32, color: Rgba) {
        unsafe {
            use windows::Win32::Graphics::Direct2D::Common::D2D_POINT_2F;
            use windows::Win32::Graphics::Direct2D::D2D1_ELLIPSE;
            self.brush.SetColor(&color.to_d2d());
            let el = D2D1_ELLIPSE {
                point: D2D_POINT_2F { x: cx, y: cy },
                radiusX: rx,
                radiusY: ry,
            };
            self.dc_target.FillEllipse(&el, &self.brush);
        }
    }

    pub fn stroke_ellipse(&self, cx: f32, cy: f32, rx: f32, ry: f32, stroke_w: f32, color: Rgba) {
        unsafe {
            use windows::Win32::Graphics::Direct2D::Common::D2D_POINT_2F;
            use windows::Win32::Graphics::Direct2D::D2D1_ELLIPSE;
            self.brush.SetColor(&color.to_d2d());
            let el = D2D1_ELLIPSE {
                point: D2D_POINT_2F { x: cx, y: cy },
                radiusX: rx,
                radiusY: ry,
            };
            self.dc_target.DrawEllipse(&el, &self.brush, stroke_w, None);
        }
    }

    pub fn fill_rect(&self, x: f32, y: f32, w: f32, h: f32, color: Rgba) {
        unsafe {
            self.brush.SetColor(&color.to_d2d());
            let rc = D2D_RECT_F {
                left: x,
                top: y,
                right: x + w,
                bottom: y + h,
            };
            self.dc_target.FillRectangle(&rc, &self.brush);
        }
    }

    pub fn draw_line(&self, x1: f32, y1: f32, x2: f32, y2: f32, stroke_w: f32, color: Rgba) {
        unsafe {
            use windows::Win32::Graphics::Direct2D::Common::D2D_POINT_2F;
            self.brush.SetColor(&color.to_d2d());
            self.dc_target.DrawLine(
                D2D_POINT_2F { x: x1, y: y1 },
                D2D_POINT_2F { x: x2, y: y2 },
                &self.brush,
                stroke_w,
                None,
            );
        }
    }

    pub fn draw_text(
        &self,
        text: &str,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        font_size: f32,
        weight: u8, // 0=normal, 1=semibold, 2=bold
        align: i8,  // -1=left, 0=center, 1=right
        color: Rgba,
    ) {
        unsafe {
            let key = ((font_size * 10.0).round().max(10.0) as u32, weight, align);
            let fmt = {
                let mut map = self.text_formats.borrow_mut();
                if let Some(existing) = map.get(&key) {
                    existing.clone()
                } else {
                    let fw = match weight {
                        2 => DWRITE_FONT_WEIGHT_BOLD,
                        1 => DWRITE_FONT_WEIGHT_SEMI_BOLD,
                        _ => DWRITE_FONT_WEIGHT_NORMAL,
                    };
                    let Ok(created) = self.dwrite_factory.CreateTextFormat(
                        w!("Segoe UI Variable Text"),
                        None,
                        fw,
                        DWRITE_FONT_STYLE_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        font_size,
                        w!("en-US"),
                    ) else {
                        return;
                    };
                    let ta = match align {
                        0 => DWRITE_TEXT_ALIGNMENT_CENTER,
                        1 => DWRITE_TEXT_ALIGNMENT_TRAILING,
                        _ => DWRITE_TEXT_ALIGNMENT_LEADING,
                    };
                    let _ = created.SetTextAlignment(ta);
                    let _ = created.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                    if map.len() >= 64 {
                        map.clear();
                    }
                    map.insert(key, created.clone());
                    created
                }
            };
            self.brush.SetColor(&color.to_d2d());
            let hs = HSTRING::from(text);
            let rect = D2D_RECT_F {
                left: x,
                top: y,
                right: x + w,
                bottom: y + h,
            };
            self.dc_target.DrawText(
                hs.as_wide(),
                &fmt,
                &rect,
                &self.brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
                Default::default(),
            );
        }
    }

    pub fn draw_cached_bitmap(
        &self,
        key: &str,
        bgra_premul: &[u8],
        bw: u32,
        bh: u32,
        dx: f32,
        dy: f32,
        dw: f32,
        dh: f32,
        opacity: f32,
    ) {
        if bw == 0 || bh == 0 || bgra_premul.len() < (bw * bh * 4) as usize {
            return;
        }
        unsafe {
            let bmp = {
                let mut cache = self.bitmaps.borrow_mut();
                if let Some(existing) = cache.get(key) {
                    existing.clone()
                } else {
                    let props = D2D1_BITMAP_PROPERTIES {
                        pixelFormat: D2D1_PIXEL_FORMAT {
                            format: DXGI_FORMAT_B8G8R8A8_UNORM,
                            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                        },
                        dpiX: 96.0,
                        dpiY: 96.0,
                    };
                    let Ok(created) = self.dc_target.CreateBitmap(
                        D2D_SIZE_U {
                            width: bw,
                            height: bh,
                        },
                        Some(bgra_premul.as_ptr() as *const _),
                        bw * 4,
                        &props,
                    ) else {
                        return;
                    };
                    if cache.len() >= 64 {
                        cache.clear();
                    }
                    cache.insert(key.to_string(), created.clone());
                    created
                }
            };
            let dst = D2D_RECT_F {
                left: dx,
                top: dy,
                right: dx + dw,
                bottom: dy + dh,
            };
            self.dc_target.DrawBitmap(
                &bmp,
                Some(&dst),
                opacity,
                Default::default(),
                None,
            );
        }
    }

    pub fn factory(&self) -> &ID2D1Factory {
        &self.d2d_factory
    }
}

impl Drop for LayeredCanvas {
    fn drop(&mut self) {
        unsafe {
            if !self.old_obj.is_invalid() {
                SelectObject(self.hdc, self.old_obj);
            }
            if !self.hbmp.is_invalid() {
                let _ = DeleteObject(self.hbmp);
            }
            if !self.hdc.is_invalid() {
                let _ = DeleteDC(self.hdc);
            }
        }
    }
}

/// Decodes raw PNG/JPEG/BMP/WebP/GIF bytes via Windows WIC into premultiplied BGRA bytes + (width, height).
pub fn decode_image_bytes(raw: &[u8], max_dim: u32) -> Option<(Vec<u8>, u32, u32)> {
    use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK};
    use windows::Win32::Graphics::Imaging::{
        CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICBitmapSource,
        IWICImagingFactory, WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant,
        WICBitmapPaletteTypeMedianCut, WICDecodeMetadataCacheOnLoad,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_MULTITHREADED,
    };

    if raw.is_empty() {
        return None;
    }
    unsafe {
        let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
        let uninit = hr == S_OK || hr == S_FALSE || (hr != RPC_E_CHANGED_MODE && hr.is_ok());
        let res = (|| -> Option<(Vec<u8>, u32, u32)> {
            let factory: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
            let stream = factory.CreateStream().ok()?;
            stream.InitializeFromMemory(raw).ok()?;
            let decoder = factory
                .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnLoad)
                .ok()?;
            let frame = decoder.GetFrame(0).ok()?;
            let mut w = 0u32;
            let mut h = 0u32;
            frame.GetSize(&mut w, &mut h).ok()?;
            if w == 0 || h == 0 {
                return None;
            }
            let (out_w, out_h) = if max_dim > 0 && (w > max_dim || h > max_dim) {
                if w >= h {
                    (max_dim, ((h as u64 * max_dim as u64) / w as u64).max(1) as u32)
                } else {
                    (((w as u64 * max_dim as u64) / h as u64).max(1) as u32, max_dim)
                }
            } else {
                (w, h)
            };

            let src: IWICBitmapSource = if out_w != w || out_h != h {
                let scaler = factory.CreateBitmapScaler().ok()?;
                scaler
                    .Initialize(&frame, out_w, out_h, WICBitmapInterpolationModeFant)
                    .ok()?;
                scaler.into()
            } else {
                frame.into()
            };

            let conv = factory.CreateFormatConverter().ok()?;
            conv.Initialize(
                &src,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeMedianCut,
            )
            .ok()?;

            let stride = out_w * 4;
            let mut bgra = vec![0u8; (stride * out_h) as usize];
            conv.CopyPixels(std::ptr::null(), stride, &mut bgra).ok()?;
            Some((bgra, out_w, out_h))
        })();
        if uninit {
            CoUninitialize();
        }
        res
    }
}

/// Decodes a `data:image/...;base64,...` URL into premultiplied BGRA bytes + (width, height).
pub fn decode_image_data_url(data_url: &str, max_dim: u32) -> Option<(Vec<u8>, u32, u32)> {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    let (_, b64) = data_url.split_once(";base64,")?;
    if !data_url.starts_with("data:image/") {
        return None;
    }
    let raw = STANDARD.decode(b64).ok()?;
    decode_image_bytes(&raw, max_dim)
}

/// Decodes an image file on disk (`<= 4 MiB`) into premultiplied BGRA bytes + (width, height).
pub fn decode_image_file(path: &str, max_dim: u32) -> Option<(Vec<u8>, u32, u32)> {
    let meta = std::fs::metadata(path).ok()?;
    if meta.len() == 0 || meta.len() > 4 * 1024 * 1024 {
        return None;
    }
    let raw = std::fs::read(path).ok()?;
    decode_image_bytes(&raw, max_dim)
}

/// Decodes a `data:image/png;base64,...` URL into premultiplied BGRA bytes + (width, height).
pub fn decode_png_data_url(data_url: &str) -> Option<(Vec<u8>, u32, u32)> {
    decode_image_data_url(data_url, 0)
}
