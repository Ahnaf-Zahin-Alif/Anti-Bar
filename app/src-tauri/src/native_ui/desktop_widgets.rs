use crate::config::AppConfig;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct IcsEvent {
    pub summary: String,
    pub dtstart: String,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WidgetRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// Magnetic snap aligns dragged widget edges and standard 16px gaps against sibling cards.
pub fn snap_widget_position(dragged: WidgetRect, others: &[WidgetRect], threshold: i32) -> (i32, i32) {
    let mut best_x = dragged.x;
    let mut best_y = dragged.y;
    let mut dx_min = threshold + 1;
    let mut dy_min = threshold + 1;
    const GAP: i32 = 16;

    for o in others {
        let x_candidates = [o.x, o.x + o.w + GAP, o.x - dragged.w - GAP, o.x + o.w - dragged.w];
        for cx in x_candidates {
            let d = (dragged.x - cx).abs();
            if d < dx_min {
                dx_min = d;
                best_x = cx;
            }
        }
        let y_candidates = [o.y, o.y + o.h + GAP, o.y - dragged.h - GAP, o.y + o.h - dragged.h];
        for cy in y_candidates {
            let d = (dragged.y - cy).abs();
            if d < dy_min {
                dy_min = d;
                best_y = cy;
            }
        }
    }
    (best_x, best_y)
}

pub fn parse_https_url(url: &str) -> Option<(String, String)> {
    let trimmed = url.trim();
    let rest = trimmed.strip_prefix("https://")?;
    if rest.is_empty() {
        return None;
    }
    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
    let host = host.trim();
    if host.is_empty() || host.contains(char::is_whitespace) {
        return None;
    }
    Some((host.to_string(), format!("/{}", path)))
}

/// Parses VEVENT SUMMARY and DTSTART fields from an iCalendar (.ics) payload, unfolding RFC 5545 folded lines.
pub fn parse_ics_events(ics_text: &str) -> Vec<IcsEvent> {
    let mut unfolded = Vec::<String>::new();
    for raw in ics_text.lines() {
        let line = raw.trim_end_matches('\r');
        if let Some(cont) = line.strip_prefix(' ').or_else(|| line.strip_prefix('\t')) {
            if let Some(last) = unfolded.last_mut() {
                last.push_str(cont);
                continue;
            }
        }
        unfolded.push(line.to_string());
    }

    enum IcsParseState {
        Outside,
        InEvent { summary: String, dtstart: String },
    }

    let mut events = Vec::new();
    let mut state = IcsParseState::Outside;

    for raw in unfolded {
        let line = raw.trim();
        if line.eq_ignore_ascii_case("BEGIN:VEVENT") {
            state = IcsParseState::InEvent {
                summary: String::new(),
                dtstart: String::new(),
            };
        } else if line.eq_ignore_ascii_case("END:VEVENT") {
            if let IcsParseState::InEvent { summary, dtstart } =
                std::mem::replace(&mut state, IcsParseState::Outside)
            {
                if !summary.is_empty() {
                    events.push(IcsEvent { summary, dtstart });
                }
            }
        } else if let IcsParseState::InEvent { summary, dtstart } = &mut state {
            if let Some((prop, val)) = line.split_once(':') {
                let name = prop.split(';').next().unwrap_or("").trim();
                if name.eq_ignore_ascii_case("SUMMARY") {
                    *summary = val
                        .trim()
                        .replace("\\n", " ")
                        .replace("\\,", ",")
                        .replace("\\;", ";");
                } else if name.eq_ignore_ascii_case("DTSTART") {
                    *dtstart = val.trim().to_string();
                }
            }
        }
    }
    events.sort_by(|a, b| a.dtstart.cmp(&b.dtstart));
    events.truncate(20);
    events
}

pub fn sync_cards(cfg: &AppConfig) {
    // Native card window layout coordinates for Vinyl (332px), Calendar (332px), and Memo (332px)
    let mut rects = Vec::new();
    if cfg.vinyl_enabled {
        rects.push(WidgetRect { x: 48, y: 120, w: 332, h: 148 });
    }
    if cfg.calendar_enabled {
        let base = WidgetRect { x: 48, y: 284, w: 332, h: 240 };
        let (sx, sy) = snap_widget_position(base, &rects, 14);
        rects.push(WidgetRect { x: sx, y: sy, ..base });
    }
    if cfg.memo_enabled {
        let base = WidgetRect { x: 48, y: 540, w: 332, h: 200 };
        let (sx, sy) = snap_widget_position(base, &rects, 14);
        rects.push(WidgetRect { x: sx, y: sy, ..base });
    }
    #[cfg(windows)]
    sync_cards_window(cfg, &rects);
}

#[cfg(windows)]
fn sync_cards_window(cfg: &AppConfig, rects: &[WidgetRect]) {
    use super::renderer::{monitor_rect_for_config, surface_palette, LayeredCanvas, WindowSlot};
    use std::sync::{Mutex, OnceLock};
    use windows::core::w;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, RegisterClassExW, SetTimer, ShowWindow, SW_SHOWNOACTIVATE,
        WM_APP, WM_DESTROY, WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
        WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT, WS_POPUP,
    };

    const WM_APP_CARDS: u32 = WM_APP + 15;
    static CARDS_SLOT: WindowSlot = WindowSlot::new();
    static CARDS_STATE: OnceLock<Mutex<(AppConfig, Vec<WidgetRect>)>> = OnceLock::new();

    let enabled = !rects.is_empty();
    let store = CARDS_STATE.get_or_init(|| Mutex::new((cfg.clone(), rects.to_vec())));
    if let Ok(mut g) = store.lock() {
        *g = (cfg.clone(), rects.to_vec());
    }
    CARDS_SLOT.set_visible(enabled, SW_SHOWNOACTIVATE);
    if enabled {
        CARDS_SLOT.post(WM_APP_CARDS);
    }
    if !enabled || !CARDS_SLOT.try_begin_create() {
        return;
    }

    std::thread::spawn(move || unsafe {
        static CANVAS: OnceLock<Mutex<Option<LayeredCanvas>>> = OnceLock::new();

        unsafe fn paint_cards(hwnd: HWND) {
            let Some(state) = CARDS_STATE.get().and_then(|m| m.lock().ok()).map(|g| g.clone()) else {
                return;
            };
            let (cfg, rects) = state;
            if rects.is_empty() {
                return;
            }
            let max_bottom = rects.iter().map(|r| r.y + r.h).max().unwrap_or(400);
            let win_w = 348i32;
            let win_h = (max_bottom - 100).max(160);
            let mon = monitor_rect_for_config(&cfg, !cfg.hide_windows_taskbar);
            let c_cell = CANVAS.get_or_init(|| Mutex::new(LayeredCanvas::new().ok()));
            let Ok(mut cg) = c_cell.lock() else {
                return;
            };
            let Some(canvas) = cg.as_mut() else {
                return;
            };
            if canvas.ensure_size(win_w, win_h).is_err() {
                return;
            }
            let pal = surface_palette(&cfg.theme, &cfg.glass_material);
            let media = if cfg.vinyl_enabled {
                Some(crate::system_panels::read_current_media())
            } else {
                None
            };
            canvas.begin_draw();
            let mut idx = 0usize;
            if cfg.vinyl_enabled {
                if let Some(r) = rects.get(idx) {
                    let y = (r.y - 110) as f32;
                    canvas.fill_rounded_rect(4.0, y, r.w as f32, r.h as f32, 18.0, pal.bg);
                    canvas.stroke_rounded_rect(4.0, y, r.w as f32, r.h as f32, 18.0, 1.0, pal.border);
                    let m = media.as_ref();
                    let title = m.filter(|x| !x.title.is_empty()).map(|x| x.title.as_str()).unwrap_or("Vinyl Player");
                    let artist = m.filter(|x| !x.artist.is_empty()).map(|x| x.artist.as_str()).unwrap_or("No active track");
                    canvas.draw_text("NOW PLAYING", 20.0, y + 14.0, 290.0, 18.0, 10.5, 1, -1, pal.muted);
                    canvas.draw_text(title, 20.0, y + 40.0, 290.0, 24.0, 14.5, 1, -1, pal.fg);
                    canvas.draw_text(artist, 20.0, y + 68.0, 290.0, 20.0, 12.0, 0, -1, pal.muted);
                }
                idx += 1;
            }
            if cfg.calendar_enabled {
                if let Some(r) = rects.get(idx) {
                    let y = (r.y - 110) as f32;
                    canvas.fill_rounded_rect(4.0, y, r.w as f32, r.h as f32, 18.0, pal.bg);
                    canvas.stroke_rounded_rect(4.0, y, r.w as f32, r.h as f32, 18.0, 1.0, pal.border);
                    let lt = windows::Win32::System::SystemInformation::GetLocalTime();
                    canvas.draw_text(&format!("Calendar · {:04}-{:02}-{:02}", lt.wYear, lt.wMonth, lt.wDay), 20.0, y + 14.0, 290.0, 20.0, 12.0, 1, -1, pal.fg);
                    if cfg.agenda_items.is_empty() {
                        canvas.draw_text("No upcoming events", 20.0, y + 52.0, 290.0, 22.0, 12.0, 0, -1, pal.muted);
                    } else {
                        for (i, ev) in cfg.agenda_items.iter().take(4).enumerate() {
                            canvas.draw_text(&format!("{}  {}", ev.time, ev.title), 20.0, y + 48.0 + i as f32 * 24.0, 290.0, 20.0, 11.5, 0, -1, pal.muted);
                        }
                    }
                }
                idx += 1;
            }
            if cfg.memo_enabled {
                if let Some(r) = rects.get(idx) {
                    let y = (r.y - 110) as f32;
                    canvas.fill_rounded_rect(4.0, y, r.w as f32, r.h as f32, 18.0, pal.bg);
                    canvas.stroke_rounded_rect(4.0, y, r.w as f32, r.h as f32, 18.0, 1.0, pal.border);
                    canvas.draw_text(&cfg.memo_title, 20.0, y + 14.0, 290.0, 20.0, 12.5, 1, -1, pal.fg);
                    for (i, todo) in cfg.memo_todos.iter().take(4).enumerate() {
                        let mark = if todo.done { "[x]" } else { "[ ]" };
                        canvas.draw_text(&format!("{} {}", mark, todo.text), 20.0, y + 46.0 + i as f32 * 24.0, 290.0, 20.0, 11.5, 0, -1, pal.muted);
                    }
                }
            }
            canvas.end_draw_and_present(hwnd, mon.left + 40, mon.top + 110);
        }

        unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
            match msg {
                WM_TIMER | WM_APP_CARDS => {
                    if CARDS_SLOT.is_visible() {
                        paint_cards(hwnd);
                    }
                    LRESULT(0)
                }
                WM_DESTROY => {
                    CARDS_SLOT.set_destroyed();
                    LRESULT(0)
                }
                _ => DefWindowProcW(hwnd, msg, wparam, lparam),
            }
        }

        let cls = w!("AntiBarDesktopCardsClass");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wnd_proc),
            lpszClassName: cls,
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_LAYERED,
            cls,
            w!("Anti-Bar Desktop Cards"),
            WS_POPUP,
            40,
            110,
            348,
            640,
            None,
            None,
            None,
            None,
        ) else {
            CARDS_SLOT.set_destroyed();
            return;
        };
        CARDS_SLOT.set_created(hwnd, true);
        let _ = SetTimer(hwnd, 1, 5_000, None);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        CARDS_SLOT.post(WM_APP_CARDS);

        let mut msg = windows::Win32::UI::WindowsAndMessaging::MSG::default();
        while windows::Win32::UI::WindowsAndMessaging::GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = windows::Win32::UI::WindowsAndMessaging::TranslateMessage(&msg);
            windows::Win32::UI::WindowsAndMessaging::DispatchMessageW(&msg);
        }
    });
}
