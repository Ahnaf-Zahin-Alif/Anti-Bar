#![cfg(windows)]

use super::renderer::{
    exp_smooth, monitor_rect_for_config, FrameTimer, LayeredCanvas, Rgba, WindowSlot,
};
use crate::config::AppConfig;
use crate::system_panels::{self, MediaState};
use std::sync::{Mutex, OnceLock};
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, KillTimer, RegisterClassExW, SetTimer, ShowWindow,
    SW_SHOWNOACTIVATE, WM_APP, WM_DESTROY, WM_LBUTTONUP, WM_MOUSEMOVE, WM_TIMER, WNDCLASSEXW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const WM_MOUSELEAVE: u32 = 0x02A3;

pub const WM_APP_NOTCH_CONFIG: u32 = WM_APP + 21;
const TIMER_ANIM: usize = 1;
const TIMER_POLL: usize = 2;

#[derive(Clone, Copy, PartialEq, Eq)]
enum NotchTab {
    Media,
    Focus,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NotchDisplayState {
    Disabled,
    Collapsed,
    Expanded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FocusTimerState {
    Idle { total_sec: u32 },
    Running { total_sec: u32, left_sec: u32 },
    Paused { total_sec: u32, left_sec: u32 },
    Finished { total_sec: u32 },
}

impl FocusTimerState {
    fn left_sec(self) -> u32 {
        match self {
            Self::Idle { total_sec } => total_sec,
            Self::Running { left_sec, .. } | Self::Paused { left_sec, .. } => left_sec,
            Self::Finished { .. } => 0,
        }
    }

    fn total_sec(self) -> u32 {
        match self {
            Self::Idle { total_sec }
            | Self::Running { total_sec, .. }
            | Self::Paused { total_sec, .. }
            | Self::Finished { total_sec } => total_sec,
        }
    }

    fn is_running(self) -> bool {
        matches!(self, Self::Running { .. })
    }

    fn tick_one_sec(self) -> Self {
        match self {
            Self::Running { total_sec, left_sec } if left_sec > 1 => Self::Running {
                total_sec,
                left_sec: left_sec - 1,
            },
            Self::Running { total_sec, .. } => Self::Finished { total_sec },
            other => other,
        }
    }

    fn toggle_start_pause(self) -> Self {
        match self {
            Self::Idle { total_sec } | Self::Finished { total_sec } => Self::Running {
                total_sec,
                left_sec: total_sec,
            },
            Self::Running { total_sec, left_sec } => Self::Paused { total_sec, left_sec },
            Self::Paused { total_sec, left_sec } => Self::Running { total_sec, left_sec },
        }
    }

    fn reset(self) -> Self {
        Self::Idle {
            total_sec: self.total_sec(),
        }
    }
}

struct NotchState {
    cfg: AppConfig,
    display: NotchDisplayState,
    expand_t: f32,
    tab: NotchTab,
    media: MediaState,
    lyrics_line: String,
    last_track_key: String,
    focus: FocusTimerState,
    animating: bool,
}

static NOTCH_SLOT: WindowSlot = WindowSlot::new();
static NOTCH_STATE: OnceLock<Mutex<NotchState>> = OnceLock::new();
static ON_OPEN_POPOVER: OnceLock<Box<dyn Fn(i32, i32) + Send + Sync>> = OnceLock::new();

pub fn spawn_notch(cfg: AppConfig, on_open_popover: impl Fn(i32, i32) + Send + Sync + 'static) {
    let _ = ON_OPEN_POPOVER.set(Box::new(on_open_popover));
    let _ = NOTCH_STATE.get_or_init(|| {
        Mutex::new(NotchState {
            display: if cfg.notch_enabled {
                NotchDisplayState::Collapsed
            } else {
                NotchDisplayState::Disabled
            },
            cfg: cfg.clone(),
            expand_t: 0.0,
            tab: NotchTab::Media,
            media: MediaState::default(),
            lyrics_line: String::new(),
            last_track_key: String::new(),
            focus: FocusTimerState::Idle { total_sec: 25 * 60 },
            animating: true,
        })
    });

    std::thread::spawn(move || unsafe {
        let cls = w!("AntiBarNativeNotchClass");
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
            w!("Anti-Bar Notch"),
            WS_POPUP,
            0,
            0,
            420,
            160,
            None,
            None,
            None,
            None,
        ) else {
            return;
        };
        NOTCH_SLOT.set_created(hwnd, cfg.notch_enabled);
        let _ = SetTimer(hwnd, TIMER_POLL, 1000, None);
        let _ = SetTimer(hwnd, TIMER_ANIM, 16, None);
        if cfg.notch_enabled {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }

        let mut msg = windows::Win32::UI::WindowsAndMessaging::MSG::default();
        while windows::Win32::UI::WindowsAndMessaging::GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = windows::Win32::UI::WindowsAndMessaging::TranslateMessage(&msg);
            windows::Win32::UI::WindowsAndMessaging::DispatchMessageW(&msg);
        }
    });
}

pub fn update_config(cfg: AppConfig) {
    let enabled = cfg.notch_enabled;
    if let Some(cell) = NOTCH_STATE.get() {
        if let Ok(mut st) = cell.lock() {
            st.display = if enabled {
                match st.display {
                    NotchDisplayState::Expanded => NotchDisplayState::Expanded,
                    _ => NotchDisplayState::Collapsed,
                }
            } else {
                NotchDisplayState::Disabled
            };
            st.cfg = cfg;
            st.animating = true;
        }
    }
    NOTCH_SLOT.set_visible(enabled, SW_SHOWNOACTIVATE);
    NOTCH_SLOT.post(WM_APP_NOTCH_CONFIG);
}

pub fn toggle_visibility() {
    let next = !NOTCH_SLOT.is_visible();
    if let Some(cell) = NOTCH_STATE.get() {
        if let Ok(mut st) = cell.lock() {
            st.display = if next {
                NotchDisplayState::Collapsed
            } else {
                NotchDisplayState::Disabled
            };
        }
    }
    NOTCH_SLOT.set_visible(next, SW_SHOWNOACTIVATE);
    if next {
        NOTCH_SLOT.post(WM_APP_NOTCH_CONFIG);
    }
}

fn poll_media_and_timer() {
    let media = system_panels::read_current_media();
    let Some(cell) = NOTCH_STATE.get() else {
        return;
    };
    let mut fetch_info: Option<(String, String, f64)> = None;
    if let Ok(mut st) = cell.lock() {
        st.focus = st.focus.tick_one_sec();
        let key = format!("{}::{}", media.artist, media.title);
        if st.cfg.show_lyrics && !media.title.is_empty() && key != st.last_track_key {
            st.last_track_key = key;
            st.lyrics_line.clear();
            fetch_info = Some((media.artist.clone(), media.title.clone(), media.duration_sec));
        }
        st.media = media;
    }
    if let Some((artist, title, dur)) = fetch_info {
        std::thread::spawn(move || {
            let res = system_panels::fetch_synced_lyrics(&title, &artist, "", dur);
            let line = res
                .synced
                .first()
                .map(|l| l.text.clone())
                .or_else(|| res.plain.lines().next().map(|s| s.to_string()));
            if let Some(first) = line {
                if let Some(cell) = NOTCH_STATE.get() {
                    if let Ok(mut st) = cell.lock() {
                        st.lyrics_line = first;
                    }
                }
            }
        });
    }
}

unsafe fn render_frame(hwnd: HWND, canvas: &mut LayeredCanvas, timer: &mut FrameTimer) {
    let dt = timer.tick();
    let Some(cell) = NOTCH_STATE.get() else {
        return;
    };
    let Ok(mut st) = cell.lock() else {
        return;
    };

    let target = if st.display == NotchDisplayState::Expanded {
        1.0
    } else {
        0.0
    };
    let next_t = exp_smooth(st.expand_t, target, 18.0, dt);
    st.animating = (next_t - target).abs() > 0.002;
    st.expand_t = next_t;

    let w = 230.0 + (410.0 - 230.0) * next_t;
    let h = 34.0 + (136.0 - 34.0) * next_t;
    let win_w = 430i32;
    let win_h = 156i32;

    let mon = monitor_rect_for_config(&st.cfg, false);
    let win_x = mon.left + ((mon.right - mon.left) - win_w) / 2;
    let win_y = mon.top + 8;

    if canvas.ensure_size(win_w, win_h).is_err() {
        return;
    }
    canvas.begin_draw();

    let px = (win_w as f32 - w) * 0.5;
    let py = 4.0;
    let r = 17.0 + 7.0 * next_t;

    canvas.fill_rounded_rect(px - 2.0, py + 2.0, w + 4.0, h + 2.0, r + 1.0, Rgba::new(0.0, 0.0, 0.0, 0.35));
    canvas.fill_rounded_rect(px, py, w, h, r, Rgba::new(0.06, 0.07, 0.09, 0.90));
    canvas.stroke_rounded_rect(px, py, w, h, r, 1.0, Rgba::new(1.0, 1.0, 1.0, 0.16));

    let st_time = windows::Win32::System::SystemInformation::GetLocalTime();
    let clock = format!("{:02}:{:02}", st_time.wHour, st_time.wMinute);

    if next_t < 0.35 {
        canvas.draw_text(&clock, px + 14.0, py, 70.0, h, 12.5, 1, -1, Rgba::new(0.96, 0.97, 1.0, 0.95));
        let status = if !st.media.title.is_empty() {
            st.media.title.clone()
        } else if st.focus.is_running() {
            let left = st.focus.left_sec();
            format!("{:02}:{:02}", left / 60, left % 60)
        } else {
            "Idle".into()
        };
        canvas.draw_text(
            &status,
            px + 84.0,
            py,
            w - 100.0,
            h,
            12.0,
            0,
            1,
            Rgba::new(0.75, 0.82, 0.95, 0.92),
        );
    } else {
        // Header tabs + Control Center button
        let media_bg = if st.tab == NotchTab::Media {
            Rgba::new(1.0, 1.0, 1.0, 0.14)
        } else {
            Rgba::new(1.0, 1.0, 1.0, 0.04)
        };
        let focus_bg = if st.tab == NotchTab::Focus {
            Rgba::new(1.0, 1.0, 1.0, 0.14)
        } else {
            Rgba::new(1.0, 1.0, 1.0, 0.04)
        };
        canvas.fill_rounded_rect(px + 14.0, py + 10.0, 74.0, 24.0, 8.0, media_bg);
        canvas.draw_text("Media", px + 14.0, py + 10.0, 74.0, 24.0, 11.5, 1, 0, Rgba::new(1.0, 1.0, 1.0, 0.95));

        canvas.fill_rounded_rect(px + 94.0, py + 10.0, 74.0, 24.0, 8.0, focus_bg);
        canvas.draw_text("Focus", px + 94.0, py + 10.0, 74.0, 24.0, 11.5, 1, 0, Rgba::new(1.0, 1.0, 1.0, 0.95));

        canvas.fill_rounded_rect(px + w - 98.0, py + 10.0, 84.0, 24.0, 8.0, Rgba::new(0.24, 0.52, 0.96, 0.36));
        canvas.draw_text("Controls", px + w - 98.0, py + 10.0, 84.0, 24.0, 11.5, 1, 0, Rgba::new(0.92, 0.96, 1.0, 0.96));

        match st.tab {
            NotchTab::Media => {
                let title = if st.media.title.is_empty() {
                    "No Active Media"
                } else {
                    &st.media.title
                };
                let sub = if !st.lyrics_line.is_empty() {
                    st.lyrics_line.as_str()
                } else if !st.media.artist.is_empty() {
                    st.media.artist.as_str()
                } else {
                    "Play music to see Now Playing & Lyrics"
                };
                canvas.draw_text(title, px + 16.0, py + 42.0, w - 32.0, 22.0, 14.0, 1, -1, Rgba::new(1.0, 1.0, 1.0, 0.96));
                canvas.draw_text(sub, px + 16.0, py + 64.0, w - 32.0, 18.0, 11.5, 0, -1, Rgba::new(0.70, 0.76, 0.86, 0.88));

                // Prev / Play-Pause / Next buttons
                let btn_y = py + 92.0;
                canvas.fill_rounded_rect(px + 16.0, btn_y, 76.0, 28.0, 9.0, Rgba::new(1.0, 1.0, 1.0, 0.10));
                canvas.draw_text("Prev", px + 16.0, btn_y, 76.0, 28.0, 12.0, 1, 0, Rgba::new(1.0, 1.0, 1.0, 0.92));

                let pp_label = if st.media.is_playing { "Pause" } else { "Play" };
                canvas.fill_rounded_rect(px + 100.0, btn_y, 92.0, 28.0, 9.0, Rgba::new(1.0, 1.0, 1.0, 0.18));
                canvas.draw_text(pp_label, px + 100.0, btn_y, 92.0, 28.0, 12.0, 1, 0, Rgba::new(1.0, 1.0, 1.0, 0.98));

                canvas.fill_rounded_rect(px + 200.0, btn_y, 76.0, 28.0, 9.0, Rgba::new(1.0, 1.0, 1.0, 0.10));
                canvas.draw_text("Next", px + 200.0, btn_y, 76.0, 28.0, 12.0, 1, 0, Rgba::new(1.0, 1.0, 1.0, 0.92));
            }
            NotchTab::Focus => {
                let left = st.focus.left_sec();
                let rem = format!("{:02}:{:02}", left / 60, left % 60);
                canvas.draw_text(&rem, px + 16.0, py + 44.0, 140.0, 42.0, 28.0, 2, -1, Rgba::new(1.0, 1.0, 1.0, 0.96));
                let act_lbl = if st.focus.is_running() { "Pause" } else { "Start" };
                canvas.fill_rounded_rect(px + 16.0, py + 94.0, 88.0, 26.0, 8.0, Rgba::new(0.24, 0.65, 0.44, 0.72));
                canvas.draw_text(act_lbl, px + 16.0, py + 94.0, 88.0, 26.0, 12.0, 1, 0, Rgba::new(1.0, 1.0, 1.0, 0.98));

                canvas.fill_rounded_rect(px + 112.0, py + 94.0, 72.0, 26.0, 8.0, Rgba::new(1.0, 1.0, 1.0, 0.12));
                canvas.draw_text("Reset", px + 112.0, py + 94.0, 72.0, 26.0, 12.0, 1, 0, Rgba::new(1.0, 1.0, 1.0, 0.92));

                for (idx, mins) in [5u32, 15, 25, 45].iter().enumerate() {
                    let bx = px + 200.0 + idx as f32 * 48.0;
                    canvas.fill_rounded_rect(bx, py + 94.0, 42.0, 26.0, 8.0, Rgba::new(1.0, 1.0, 1.0, 0.10));
                    canvas.draw_text(&format!("{}m", mins), bx, py + 94.0, 42.0, 26.0, 11.0, 1, 0, Rgba::new(1.0, 1.0, 1.0, 0.9));
                }
            }
        }
    }

    canvas.end_draw_and_present(hwnd, win_x, win_y);
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    static CANVAS: OnceLock<Mutex<Option<LayeredCanvas>>> = OnceLock::new();
    static TIMER: OnceLock<Mutex<Option<FrameTimer>>> = OnceLock::new();

    match msg {
        WM_MOUSEMOVE => {
            if let Some(cell) = NOTCH_STATE.get() {
                if let Ok(mut st) = cell.lock() {
                    if st.display == NotchDisplayState::Collapsed {
                        st.display = NotchDisplayState::Expanded;
                        st.animating = true;
                    }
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
            if let Some(cell) = NOTCH_STATE.get() {
                if let Ok(mut st) = cell.lock() {
                    if st.display == NotchDisplayState::Expanded {
                        st.display = NotchDisplayState::Collapsed;
                        st.animating = true;
                    }
                }
            }
            let _ = SetTimer(hwnd, TIMER_ANIM, 16, None);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let lx = (lparam.0 & 0xffff) as i16 as f32;
            let ly = ((lparam.0 >> 16) & 0xffff) as i16 as f32;
            let px = (430.0 - 410.0) * 0.5;
            let py = 4.0;
            if let Some(cell) = NOTCH_STATE.get() {
                if let Ok(mut st) = cell.lock() {
                    if st.expand_t < 0.85 {
                        st.display = NotchDisplayState::Expanded;
                        st.animating = true;
                    } else if ly >= py + 10.0 && ly <= py + 34.0 {
                        if lx >= px + 14.0 && lx <= px + 88.0 {
                            st.tab = NotchTab::Media;
                        } else if lx >= px + 94.0 && lx <= px + 168.0 {
                            st.tab = NotchTab::Focus;
                        } else if lx >= px + 410.0 - 98.0 {
                            let mon = monitor_rect_for_config(&st.cfg, false);
                            let pop_x = mon.left + ((mon.right - mon.left) - 360) / 2;
                            if let Some(cb) = ON_OPEN_POPOVER.get() {
                                cb(pop_x, mon.top + 152);
                            }
                        }
                    } else if st.tab == NotchTab::Media && ly >= py + 92.0 && ly <= py + 120.0 {
                        if lx >= px + 16.0 && lx <= px + 92.0 {
                            let _ = system_panels::media_control("prev");
                        } else if lx >= px + 100.0 && lx <= px + 192.0 {
                            let _ = system_panels::media_control("play_pause");
                        } else if lx >= px + 200.0 && lx <= px + 276.0 {
                            let _ = system_panels::media_control("next");
                        }
                    } else if st.tab == NotchTab::Focus && ly >= py + 94.0 && ly <= py + 120.0 {
                        if lx >= px + 16.0 && lx <= px + 104.0 {
                            st.focus = st.focus.toggle_start_pause();
                        } else if lx >= px + 112.0 && lx <= px + 184.0 {
                            st.focus = st.focus.reset();
                        } else {
                            for (idx, mins) in [5u32, 15, 25, 45].iter().enumerate() {
                                let bx = px + 200.0 + idx as f32 * 48.0;
                                if lx >= bx && lx <= bx + 42.0 {
                                    st.focus = FocusTimerState::Idle { total_sec: mins * 60 };
                                }
                            }
                        }
                    }
                    st.animating = true;
                }
            }
            let _ = SetTimer(hwnd, TIMER_ANIM, 16, None);
            LRESULT(0)
        }
        WM_TIMER => {
            if !NOTCH_SLOT.is_visible() {
                return LRESULT(0);
            }
            if wparam.0 == TIMER_POLL {
                poll_media_and_timer();
            }
            let c_cell = CANVAS.get_or_init(|| Mutex::new(LayeredCanvas::new().ok()));
            let t_cell = TIMER.get_or_init(|| Mutex::new(Some(FrameTimer::new())));
            if let (Ok(mut cg), Ok(mut tg)) = (c_cell.lock(), t_cell.lock()) {
                if let (Some(c), Some(t)) = (cg.as_mut(), tg.as_mut()) {
                    render_frame(hwnd, c, t);
                }
            }
            if wparam.0 == TIMER_ANIM {
                let keep = NOTCH_STATE
                    .get()
                    .and_then(|m| m.lock().ok())
                    .map(|s| s.animating)
                    .unwrap_or(false);
                if !keep {
                    let _ = KillTimer(hwnd, TIMER_ANIM);
                }
            }
            LRESULT(0)
        }
        WM_APP_NOTCH_CONFIG => {
            let _ = SetTimer(hwnd, TIMER_ANIM, 16, None);
            LRESULT(0)
        }
        WM_DESTROY => {
            NOTCH_SLOT.set_destroyed();
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[cfg(test)]
mod tests {
    use super::FocusTimerState;

    #[test]
    fn focus_timer_state_transitions() {
        let s = FocusTimerState::Idle { total_sec: 120 };
        assert!(!s.is_running());
        let s = s.toggle_start_pause();
        assert_eq!(s, FocusTimerState::Running { total_sec: 120, left_sec: 120 });
        let s = s.tick_one_sec();
        assert_eq!(s, FocusTimerState::Running { total_sec: 120, left_sec: 119 });
        let s = s.toggle_start_pause();
        assert_eq!(s, FocusTimerState::Paused { total_sec: 120, left_sec: 119 });
        let s = FocusTimerState::Running { total_sec: 120, left_sec: 1 }.tick_one_sec();
        assert_eq!(s, FocusTimerState::Finished { total_sec: 120 });
        assert_eq!(s.left_sec(), 0);
        let s = s.toggle_start_pause();
        assert_eq!(s, FocusTimerState::Running { total_sec: 120, left_sec: 120 });
        assert_eq!(s.reset(), FocusTimerState::Idle { total_sec: 120 });
    }
}
