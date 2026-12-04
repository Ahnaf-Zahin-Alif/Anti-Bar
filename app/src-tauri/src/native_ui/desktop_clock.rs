use crate::config::AppConfig;
use std::sync::{Mutex, OnceLock};

#[derive(Debug, Clone, PartialEq)]
pub struct ClockWidgetParams {
    pub enabled: bool,
    pub style: String,
    pub align: String,
    pub size: u32,
    pub top_offset: u32,
    pub use_12h: bool,
}

static LAST_PARAMS: OnceLock<Mutex<Option<ClockWidgetParams>>> = OnceLock::new();

pub fn compute_clock_origin(screen_w: i32, widget_w: i32, align: &str, top_offset: u32) -> (i32, i32) {
    let x = match align {
        "left" => 48,
        "right" => (screen_w - widget_w - 48).max(0),
        _ => ((screen_w - widget_w) / 2).max(0),
    };
    (x, top_offset as i32)
}

pub fn sync_clock_widget(cfg: &AppConfig) {
    let params = ClockWidgetParams {
        enabled: cfg.clock_enabled,
        style: cfg.clock_style.clone(),
        align: cfg.clock_align.clone(),
        size: cfg.clock_size.clamp(56, 180),
        top_offset: cfg.clock_top_offset.clamp(24, 320),
        use_12h: cfg.use_12_hour_clock,
    };
    let lock = LAST_PARAMS.get_or_init(|| Mutex::new(None));
    let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    if guard.as_ref() == Some(&params) {
        return;
    }
    *guard = Some(params.clone());

    #[cfg(windows)]
    spawn_or_update_clock_window(params);
}

#[cfg(windows)]
fn spawn_or_update_clock_window(params: ClockWidgetParams) {
    use super::renderer::{LayeredCanvas, Rgba, WindowSlot};
    use windows::core::w;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, GetSystemMetrics, RegisterClassExW, SetTimer, ShowWindow,
        SystemParametersInfoW, SM_CXSCREEN, SPI_GETWORKAREA, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
        SW_SHOWNOACTIVATE, WM_APP, WM_DESTROY, WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED,
        WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP,
    };

    const WM_APP_REDRAW: u32 = WM_APP + 10;
    static CLOCK_SLOT: WindowSlot = WindowSlot::new();
    static ACTIVE_CFG: OnceLock<Mutex<ClockWidgetParams>> = OnceLock::new();
    let store = ACTIVE_CFG.get_or_init(|| Mutex::new(params.clone()));
    *store.lock().unwrap_or_else(|e| e.into_inner()) = params.clone();

    unsafe fn work_area_x(align: &str, top_offset: u32) -> (i32, i32) {
        let mut wa = RECT::default();
        if SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(&mut wa as *mut RECT as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_ok()
        {
            let w = (wa.right - wa.left).max(620);
            let (rx, ry) = compute_clock_origin(w, 620, align, top_offset);
            return (wa.left + rx, wa.top + ry);
        }
        let sw = GetSystemMetrics(SM_CXSCREEN);
        compute_clock_origin(sw, 620, align, top_offset)
    }

    CLOCK_SLOT.set_visible(params.enabled, SW_SHOWNOACTIVATE);
    if params.enabled {
        CLOCK_SLOT.post(WM_APP_REDRAW);
    }
    if !params.enabled || !CLOCK_SLOT.try_begin_create() {
        return;
    }

    std::thread::spawn(move || unsafe {
        static CANVAS: OnceLock<Mutex<Option<LayeredCanvas>>> = OnceLock::new();

        unsafe fn paint_clock(hwnd: HWND, cfg: &ClockWidgetParams) {
            let cell = CANVAS.get_or_init(|| Mutex::new(None));
            let mut guard = cell.lock().unwrap_or_else(|e| e.into_inner());
            if guard.is_none() {
                if let Ok(c) = LayeredCanvas::new() {
                    *guard = Some(c);
                }
            }
            let Some(canvas) = guard.as_mut() else {
                return;
            };
            if canvas.ensure_size(620, 220).is_err() {
                return;
            }
            let (x, y) = work_area_x(&cfg.align, cfg.top_offset);
            let st = windows::Win32::System::SystemInformation::GetLocalTime();
            let time_str = crate::prayer::format_minutes((st.wHour as i32) * 60 + st.wMinute as i32, cfg.use_12h);

            canvas.begin_draw();
            if cfg.style == "glass" {
                canvas.fill_rounded_rect(60.0, 20.0, 500.0, 160.0, 32.0, Rgba::new(0.08, 0.10, 0.14, 0.55));
                canvas.stroke_rounded_rect(60.0, 20.0, 500.0, 160.0, 32.0, 1.0, Rgba::new(1.0, 1.0, 1.0, 0.16));
            }
            // Subtle drop shadow + crisp foreground text
            canvas.draw_text(
                &time_str,
                0.0,
                22.0,
                620.0,
                160.0,
                cfg.size as f32,
                1,
                0,
                Rgba::new(0.0, 0.0, 0.0, 0.35),
            );
            canvas.draw_text(
                &time_str,
                0.0,
                20.0,
                620.0,
                160.0,
                cfg.size as f32,
                1,
                0,
                Rgba::new(0.97, 0.98, 1.0, 0.96),
            );
            canvas.end_draw_and_present(hwnd, x, y);
        }

        unsafe extern "system" fn wnd_proc(
            hwnd: HWND,
            msg: u32,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> LRESULT {
            match msg {
                WM_TIMER | WM_APP_REDRAW => {
                    let cfg = ACTIVE_CFG
                        .get()
                        .and_then(|m| m.lock().ok())
                        .map(|g| g.clone());
                    if let Some(c) = cfg {
                        if c.enabled {
                            paint_clock(hwnd, &c);
                        }
                    }
                    LRESULT(0)
                }
                WM_DESTROY => {
                    CLOCK_SLOT.set_destroyed();
                    if let Some(cell) = CANVAS.get() {
                        if let Ok(mut g) = cell.lock() {
                            *g = None;
                        }
                    }
                    LRESULT(0)
                }
                _ => DefWindowProcW(hwnd, msg, wparam, lparam),
            }
        }

        let cls = w!("AntiBarDesktopClockClass");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wnd_proc),
            lpszClassName: cls,
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let (x, y) = work_area_x(&params.align, params.top_offset);
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_LAYERED,
            cls,
            w!("Anti-Bar Desktop Clock"),
            WS_POPUP,
            x,
            y,
            620,
            220,
            None,
            None,
            None,
            None,
        ) else {
            CLOCK_SLOT.set_destroyed();
            return;
        };
        CLOCK_SLOT.set_created(hwnd, true);
        let _ = SetTimer(hwnd, 1, 10_000, None);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        CLOCK_SLOT.post(WM_APP_REDRAW);

        let mut msg = windows::Win32::UI::WindowsAndMessaging::MSG::default();
        while windows::Win32::UI::WindowsAndMessaging::GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = windows::Win32::UI::WindowsAndMessaging::TranslateMessage(&msg);
            windows::Win32::UI::WindowsAndMessaging::DispatchMessageW(&msg);
        }
    });
}
