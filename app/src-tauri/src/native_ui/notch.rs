#![cfg(windows)]

use super::gpui_host::{
    bgra_to_render_image, configure_overlay_hwnd, consume_notch_toggle, gpui_palette,
    read_config_if_newer, sync_overlay_rect, GpuiPalette,
};
use super::renderer::{decode_image_data_url, decode_image_file, exp_smooth, monitor_rect_for_config};
use crate::audio_mixer::{self, MicStatus};
use crate::clipboard::{self, ClipboardItem};
use crate::config::{self, AppConfig, MemoTodoItem};
use crate::prayer::{self, PrayerSnapshot};
use crate::shelf::{self, ShelfItem};
use crate::system_panels::{self, LyricLine, MediaState, SystemStats};
use gpui::{
    div, hsla, img, prelude::*, px, size, App, Bounds, Context, ExternalPaths, MouseButton, Point,
    Render, RenderImage, ScrollWheelEvent, Size, Window, WindowBackgroundAppearance, WindowBounds,
    WindowKind, WindowOptions,
};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows::Win32::Foundation::HWND;

const WIN_W: i32 = 460;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum NotchTab {
    Media,
    Shelf,
    Prayer,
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
            Self::Idle { total_sec } => Self::Running {
                total_sec,
                left_sec: total_sec,
            },
            Self::Running { total_sec, left_sec } => Self::Paused { total_sec, left_sec },
            Self::Paused { total_sec, left_sec } => Self::Running { total_sec, left_sec },
            Self::Finished { total_sec } => Self::Running {
                total_sec,
                left_sec: total_sec,
            },
        }
    }

    fn reset(self) -> Self {
        Self::Idle {
            total_sec: self.total_sec(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum HitId {
    PlayBtn,
    PrevBtn,
}

pub fn should_handle_click(pressed: Option<HitId>, hit: HitId, drag_cancelled: bool) -> bool {
    !drag_cancelled && pressed == Some(hit)
}

/// Steps master volume from a Win32 mouse-wheel delta (120 per notch -> 2% per notch).
pub fn step_volume_from_wheel(vol: f32, muted: bool, wheel_delta: i16) -> (f32, bool) {
    let step = (wheel_delta as f32 / 120.0) * 0.02;
    let base = if muted && wheel_delta > 0 { 0.0 } else { vol };
    let next = (base + step).clamp(0.0, 1.0);
    (next, next <= 0.005)
}

/// Active lyric window `(prev, current, next)` matching current playback position.
pub fn active_karaoke_lines(
    synced: &[LyricLine],
    pos_sec: f64,
) -> (Option<&str>, Option<&str>, Option<&str>) {
    if synced.is_empty() {
        return (None, None, None);
    }
    let idx = synced
        .iter()
        .rposition(|l| l.time_sec <= pos_sec + 0.15)
        .unwrap_or(0);
    let prev = if idx > 0 {
        Some(synced[idx - 1].text.as_str())
    } else {
        None
    };
    let cur = Some(synced[idx].text.as_str());
    let next = synced.get(idx + 1).map(|l| l.text.as_str());
    (prev, cur, next)
}

fn format_mm_ss(sec: f64) -> String {
    let total = sec.max(0.0).round() as u32;
    format!("{}:{:02}", total / 60, total % 60)
}

fn format_hh_mm_ss(sec: u64) -> String {
    let h = sec / 3600;
    let m = (sec % 3600) / 60;
    let s = sec % 60;
    format!("{:02}:{:02}:{:02}", h, m, s)
}

fn target_expanded_dims(tab: NotchTab) -> (f32, f32) {
    match tab {
        NotchTab::Media => (440.0, 228.0),
        NotchTab::Shelf => (440.0, 336.0),
        NotchTab::Prayer => (440.0, 214.0),
        NotchTab::Focus => (440.0, 178.0),
    }
}

fn current_prayer_snapshot(cfg: &AppConfig) -> Option<PrayerSnapshot> {
    if !cfg.prayer_enabled {
        return None;
    }
    let st_time = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    let tz = prayer::local_tz_offset_hours();
    Some(prayer::prayer_snapshot_at(
        st_time.wYear as i32,
        st_time.wMonth as u32,
        st_time.wDay as u32,
        st_time.wHour as u32,
        st_time.wMinute as u32,
        st_time.wSecond as u32,
        cfg.prayer_latitude,
        cfg.prayer_longitude,
        tz,
        &cfg.prayer_method,
        cfg.use_12_hour_clock,
    ))
}

struct NotchState {
    display: NotchDisplayState,
    cfg: AppConfig,
    expand_t: f32,
    cur_h: f32,
    tab: NotchTab,
    media: MediaState,
    media_synced_at: Instant,
    art_img: Option<Arc<RenderImage>>,
    synced_lyrics: Vec<LyricLine>,
    plain_lyrics: Vec<String>,
    last_track_key: String,
    focus: FocusTimerState,
    last_focus_tick: Instant,
    mic: MicStatus,
    master_vol: f32,
    master_muted: bool,
    brightness: u32,
    sys_stats: SystemStats,
    last_clip_seq: u32,
    clip_items: Vec<ClipboardItem>,
    shelf_items: Vec<ShelfItem>,
    thumb_cache: HashMap<String, Option<Arc<RenderImage>>>,
    prayer: Option<PrayerSnapshot>,
    copied_until: Option<Instant>,
    collapse_deadline: Option<Instant>,
    poll_tick: u32,
    cfg_gen: u64,
    toggle_gen: u64,
    last_rect: (i32, i32, i32, i32, bool),
    hwnd: Option<HWND>,
}

unsafe impl Send for NotchState {}

static NOTCH_STATE: OnceLock<Mutex<NotchState>> = OnceLock::new();
static ON_OPEN_POPOVER: OnceLock<Box<dyn Fn(i32, i32) + Send + Sync>> = OnceLock::new();

struct CoalescedWorker<T: Copy + Send + 'static> {
    pending: Mutex<Option<T>>,
    running: AtomicBool,
}

impl<T: Copy + Send + 'static> CoalescedWorker<T> {
    const fn new() -> Self {
        Self {
            pending: Mutex::new(None),
            running: AtomicBool::new(false),
        }
    }

    fn submit(&'static self, val: T, work: fn(T)) {
        if let Ok(mut g) = self.pending.lock() {
            *g = Some(val);
        }
        if !self.running.swap(true, Ordering::AcqRel) {
            std::thread::spawn(move || loop {
                let next = self.pending.lock().ok().and_then(|mut g| g.take());
                if let Some(v) = next {
                    work(v);
                } else {
                    self.running.store(false, Ordering::Release);
                    let more = self.pending.lock().ok().map(|g| g.is_some()).unwrap_or(false);
                    if more && !self.running.swap(true, Ordering::AcqRel) {
                        continue;
                    }
                    break;
                }
            });
        }
    }
}

static SCRUB_WORKER: CoalescedWorker<f64> = CoalescedWorker::new();
static VOLUME_WORKER: CoalescedWorker<(f32, bool)> = CoalescedWorker::new();
static BRIGHT_WORKER: CoalescedWorker<u32> = CoalescedWorker::new();

fn effective_media_pos(st: &NotchState) -> f64 {
    let base = st.media.position_sec.max(0.0);
    let pos = if st.media.is_playing {
        base + st.media_synced_at.elapsed().as_secs_f64().min(2.0)
    } else {
        base
    };
    if st.media.duration_sec > 0.0 {
        pos.min(st.media.duration_sec)
    } else {
        pos
    }
}

fn ensure_cached_thumb(
    cache: &mut HashMap<String, Option<Arc<RenderImage>>>,
    key: &str,
    data_url: Option<&str>,
    file_path: Option<&str>,
) -> Option<Arc<RenderImage>> {
    if !cache.contains_key(key) {
        if cache.len() > 28 {
            cache.clear();
        }
        let decoded = data_url
            .and_then(|u| decode_image_data_url(u, 96))
            .or_else(|| file_path.and_then(|p| decode_image_file(p, 96)))
            .and_then(|(bgra, w, h)| bgra_to_render_image(&bgra, w, h));
        cache.insert(key.to_string(), decoded);
    }
    cache.get(key).and_then(|o| o.clone())
}

fn poll_background() {
    let Some(cell) = NOTCH_STATE.get() else {
        return;
    };

    let (tick, capture_clip, expanded, prev_seq) = {
        let Ok(mut st) = cell.lock() else {
            return;
        };
        if st.display == NotchDisplayState::Disabled {
            return;
        }
        st.poll_tick = st.poll_tick.wrapping_add(1);
        (
            st.poll_tick,
            st.cfg.notch_clipboard_capture,
            st.display == NotchDisplayState::Expanded,
            st.last_clip_seq,
        )
    };

    let media = system_panels::read_current_media();
    let mic = audio_mixer::get_mic_status();
    let vol_info = if expanded || tick % 2 == 1 {
        Some(audio_mixer::get_master_volume())
    } else {
        None
    };
    let br_info = if expanded && tick % 3 == 1 {
        system_panels::get_brightness()
    } else {
        None
    };
    let stats = if expanded || tick % 2 == 1 {
        Some(system_panels::read_system_stats())
    } else {
        None
    };

    let cur_seq = if capture_clip {
        clipboard::clipboard_sequence_number()
    } else {
        prev_seq
    };
    let clip_update = if capture_clip && cur_seq != prev_seq {
        if clipboard::is_clipboard_monitor_excluded() {
            Some((cur_seq, None, None))
        } else if let Some(txt) = clipboard::read_clipboard_unicode_text() {
            Some((cur_seq, Some(txt), None))
        } else {
            Some((cur_seq, None, clipboard::read_clipboard_image_data_url()))
        }
    } else {
        None
    };

    let mut fetch_lyrics_for: Option<(String, String, String, f64)> = None;
    let mut decode_art_for: Option<(String, String)> = None;

    if let Ok(mut st) = cell.lock() {
        if st.focus.is_running() {
            let elapsed = st.last_focus_tick.elapsed().as_secs();
            if elapsed >= 1 {
                for _ in 0..elapsed.min(10) {
                    st.focus = st.focus.tick_one_sec();
                }
                st.last_focus_tick += Duration::from_secs(elapsed);
            }
        } else {
            st.last_focus_tick = Instant::now();
        }
        st.mic = mic;
        if let Some((v, m)) = vol_info {
            st.master_vol = v;
            st.master_muted = m;
        }
        if let Some(b) = br_info {
            st.brightness = b;
        }
        if let Some(s) = stats {
            st.sys_stats = s;
        }
        if let Some((seq, txt, img_d)) = clip_update {
            st.last_clip_seq = seq;
            if let Some(t) = txt {
                clipboard::push_clipboard_text(&mut st.clip_items, t);
            } else if let Some(d) = img_d {
                clipboard::push_clipboard_image(&mut st.clip_items, d);
            }
        } else {
            st.last_clip_seq = cur_seq;
        }
        st.prayer = current_prayer_snapshot(&st.cfg);

        let key = format!("{}::{}", media.title, media.artist);
        if key != st.last_track_key {
            st.last_track_key = key.clone();
            st.art_img = None;
            st.synced_lyrics.clear();
            st.plain_lyrics.clear();
            if st.cfg.show_lyrics && !media.title.is_empty() {
                fetch_lyrics_for = Some((
                    key.clone(),
                    media.title.clone(),
                    media.artist.clone(),
                    media.duration_sec,
                ));
            }
            if let Some(url) = media.thumbnail_data_url.clone() {
                decode_art_for = Some((key, url));
            }
        } else if st.art_img.is_none() {
            if let Some(url) = media.thumbnail_data_url.clone() {
                decode_art_for = Some((key, url));
            }
        }
        st.media = media;
        st.media_synced_at = Instant::now();
    }

    if let Some((track_key, title, artist, dur)) = fetch_lyrics_for {
        std::thread::spawn(move || {
            let res = system_panels::fetch_synced_lyrics(&title, &artist, "", dur);
            let plain: Vec<String> = res
                .plain
                .lines()
                .map(|l| l.trim().to_string())
                .filter(|l| !l.is_empty())
                .take(30)
                .collect();
            if let Some(cell) = NOTCH_STATE.get() {
                if let Ok(mut st) = cell.lock() {
                    if st.last_track_key == track_key {
                        st.synced_lyrics = res.synced;
                        st.plain_lyrics = plain;
                    }
                }
            }
        });
    }

    if let Some((track_key, url)) = decode_art_for {
        std::thread::spawn(move || {
            if let Some((bgra, w, h)) = decode_image_data_url(&url, 128) {
                if let Some(rimg) = bgra_to_render_image(&bgra, w, h) {
                    if let Some(cell) = NOTCH_STATE.get() {
                        if let Ok(mut st) = cell.lock() {
                            if st.last_track_key == track_key {
                                st.art_img = Some(rimg);
                            }
                        }
                    }
                }
            }
        });
    }
}

pub struct GpuiNotchView {
    last_frame: Instant,
}

impl GpuiNotchView {
    fn step_state(&mut self, window: &mut Window) -> (f32, f32, f32) {
        let now = Instant::now();
        let dt = (now - self.last_frame).as_secs_f32().clamp(0.001, 0.05);
        self.last_frame = now;

        let Some(cell) = NOTCH_STATE.get() else {
            return (276.0, 34.0, 0.0);
        };
        let mut rect_update: Option<(HWND, i32, i32, i32, i32, bool)> = None;
        let (mut w_out, mut h_out, mut t_out) = (276.0, 34.0, 0.0);

        if let Ok(mut st) = cell.lock() {
            if let Some(next_vis) = consume_notch_toggle(&mut st.toggle_gen) {
                st.display = if next_vis {
                    NotchDisplayState::Collapsed
                } else {
                    NotchDisplayState::Disabled
                };
            }
            if let Some(new_cfg) = read_config_if_newer(&mut st.cfg_gen) {
                let enabled = new_cfg.notch_enabled;
                st.display = if enabled {
                    match st.display {
                        NotchDisplayState::Expanded => NotchDisplayState::Expanded,
                        _ => NotchDisplayState::Collapsed,
                    }
                } else {
                    NotchDisplayState::Disabled
                };
                if !new_cfg.prayer_enabled && st.tab == NotchTab::Prayer {
                    st.tab = NotchTab::Media;
                }
                st.cfg = new_cfg;
            }
            if let Some(dl) = st.collapse_deadline {
                if Instant::now() >= dl {
                    st.collapse_deadline = None;
                    if st.display == NotchDisplayState::Expanded {
                        st.display = NotchDisplayState::Collapsed;
                    }
                }
            }

            let target = if st.display == NotchDisplayState::Expanded {
                1.0
            } else {
                0.0
            };
            let next_t = exp_smooth(st.expand_t, target, 18.0, dt);
            let (exp_w, exp_h) = target_expanded_dims(st.tab);
            let target_h = 34.0 + (exp_h - 34.0) * next_t;
            let next_h = exp_smooth(st.cur_h, target_h, 20.0, dt);
            st.expand_t = next_t;
            st.cur_h = next_h;

            let w = 276.0 + (exp_w - 276.0) * next_t;
            w_out = w;
            h_out = next_h;
            t_out = next_t;

            let mon = monitor_rect_for_config(&st.cfg, false);
            let is_island = st.cfg.notch_style == "island";
            let py = if is_island { 4.0 } else { 0.0 };
            let win_h = (py + next_h + 10.0).ceil().max(48.0) as i32;
            let win_x = mon.left + ((mon.right - mon.left) - WIN_W) / 2;
            let win_y = if is_island { mon.top + 10 } else { mon.top };
            let vis = st.display != NotchDisplayState::Disabled;
            let next_rect = (win_x, win_y, WIN_W, win_h, vis);
            if next_rect != st.last_rect {
                st.last_rect = next_rect;
                if let Some(hwnd) = st.hwnd {
                    rect_update = Some((hwnd, win_x, win_y, WIN_W, win_h, vis));
                }
            }
        }

        if let Some((hwnd, x, y, w, h, vis)) = rect_update {
            let scale = window.scale_factor().max(1.0);
            window.resize(size(px(w as f32 / scale), px(h as f32 / scale)));
            sync_overlay_rect(hwnd, x, y, w, h, vis);
        }

        (w_out, h_out, t_out)
    }
}

impl Render for GpuiNotchView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (w_phys, h_phys, next_t) = self.step_state(window);
        let Some(cell) = NOTCH_STATE.get() else {
            return div().size_full().into_any_element();
        };
        let Ok(mut st) = cell.lock() else {
            return div().size_full().into_any_element();
        };

        let scale_f = window.scale_factor().max(1.0);
        let pal = gpui_palette(&st.cfg.theme, &st.cfg.glass_material);
        let is_island = st.cfg.notch_style == "island";
        let pill_w = w_phys / scale_f;
        let pill_h = h_phys / scale_f;
        let r = (17.0 + 7.0 * next_t) / scale_f;

        let mut shell = div()
            .id("notch-shell")
            .w(px(pill_w))
            .h(px(pill_h))
            .bg(pal.bg)
            .border_1()
            .border_color(pal.border)
            .shadow_lg()
            .overflow_hidden()
            .flex()
            .flex_col()
            .on_hover(cx.listener(|_, hovered: &bool, _, cx| {
                if let Some(cell) = NOTCH_STATE.get() {
                    if let Ok(mut st) = cell.lock() {
                        if *hovered {
                            st.collapse_deadline = None;
                            if st.display == NotchDisplayState::Collapsed
                                && st.cfg.notch_expand_mode == "hover"
                            {
                                st.display = NotchDisplayState::Expanded;
                            }
                        } else if st.display == NotchDisplayState::Expanded {
                            st.collapse_deadline = Some(Instant::now() + Duration::from_millis(300));
                        }
                    }
                }
                cx.notify();
            }))
            .on_drop::<ExternalPaths>(cx.listener(|_, paths: &ExternalPaths, _, cx| {
                let list: Vec<String> = paths
                    .paths()
                    .iter()
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect();
                if !list.is_empty() {
                    let mut saved = None;
                    if let Some(cell) = NOTCH_STATE.get() {
                        if let Ok(mut st) = cell.lock() {
                            if shelf::push_shelf_paths(&mut st.shelf_items, &list) {
                                st.tab = NotchTab::Shelf;
                                st.display = NotchDisplayState::Expanded;
                                saved = Some(st.shelf_items.clone());
                            }
                        }
                    }
                    if let Some(items) = saved {
                        std::thread::spawn(move || shelf::save_shelf(&items));
                    }
                    cx.notify();
                }
            }));

        shell = if is_island {
            shell.rounded(px(r))
        } else {
            shell.rounded_b(px(r)).border_t_0()
        };

        if next_t < 0.35 {
            shell = shell
                .on_mouse_down(MouseButton::Left, |_, _, _| {
                    if let Some(cell) = NOTCH_STATE.get() {
                        if let Ok(mut st) = cell.lock() {
                            st.collapse_deadline = None;
                            st.display = NotchDisplayState::Expanded;
                        }
                    }
                })
                .child(render_compact_strip(&st, pal));
        } else {
            shell = shell
                .p(px(10.0))
                .gap(px(8.0))
                .child(render_header_tabs(&st, pal))
                .child(match st.tab {
                    NotchTab::Media => render_media_tab(&st, pal),
                    NotchTab::Shelf => render_shelf_tab(&mut st, pal),
                    NotchTab::Prayer => render_prayer_tab(&st, pal),
                    NotchTab::Focus => render_focus_tab(&st, pal),
                });
        }

        div()
            .size_full()
            .bg(gpui::transparent_black())
            .flex()
            .flex_col()
            .items_center()
            .pt(px(if is_island { 4.0 / scale_f } else { 0.0 }))
            .child(shell)
            .into_any_element()
    }
}

fn render_compact_strip(st: &NotchState, pal: GpuiPalette) -> gpui::Div {
    let lt = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    let clock = prayer::format_minutes(
        (lt.wHour as i32) * 60 + lt.wMinute as i32,
        st.cfg.use_12_hour_clock,
    );
    let left_s = st.focus.left_sec();
    let f_lbl = format!("{:02}:{:02}", left_s / 60, left_s % 60);
    let vol_pct = if st.master_muted {
        0
    } else {
        (st.master_vol * 100.0).round() as u32
    };

    let dot_col = if st.focus.is_running() {
        hsla(145.0 / 360.0, 0.72, 0.54, 0.98)
    } else if matches!(st.focus, FocusTimerState::Paused { .. }) {
        hsla(38.0 / 360.0, 0.88, 0.54, 0.96)
    } else {
        pal.muted
    };

    let mut row = div()
        .size_full()
        .px(px(12.0))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(pal.fg)
                        .child(clock),
                )
                .child(
                    div()
                        .px(px(7.0))
                        .py(px(2.0))
                        .rounded(px(7.0))
                        .bg(if st.focus.is_running() {
                            hsla(145.0 / 360.0, 0.55, 0.42, 0.25)
                        } else {
                            pal.card
                        })
                        .cursor_pointer()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(5.0))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                            if let Some(cell) = NOTCH_STATE.get() {
                                if let Ok(mut st) = cell.lock() {
                                    st.focus = st.focus.toggle_start_pause();
                                    st.last_focus_tick = Instant::now();
                                }
                            }
                        })
                        .child(div().size(px(6.0)).rounded_full().bg(dot_col))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(if st.focus.is_running() { pal.fg } else { pal.muted })
                                .child(f_lbl),
                        ),
                ),
        );

    let mut right = div().flex().flex_row().items_center().gap(px(6.0));
    if let Some(pr) = st.prayer.as_ref().filter(|p| {
        st.cfg.prayer_reminder_minutes > 0
            && p.remaining_secs > 0
            && p.remaining_secs <= (st.cfg.prayer_reminder_minutes as u64) * 60
    }) {
        let rem_m = (pr.remaining_secs + 59) / 60;
        right = right.child(
            div()
                .px(px(6.0))
                .py(px(2.0))
                .rounded(px(6.0))
                .bg(hsla(38.0 / 360.0, 0.85, 0.52, 0.24))
                .text_xs()
                .text_color(hsla(42.0 / 360.0, 0.92, 0.68, 0.98))
                .child(format!("{} {}m", pr.next_name, rem_m)),
        );
    }

    right = right
        .child(
            div()
                .px(px(6.0))
                .py(px(2.0))
                .rounded(px(6.0))
                .bg(pal.card)
                .hover(|s| s.bg(pal.card_hover))
                .cursor_pointer()
                .text_xs()
                .text_color(if st.mic.muted {
                    hsla(0.0, 0.85, 0.62, 0.96)
                } else if st.mic.in_use {
                    hsla(145.0 / 360.0, 0.72, 0.54, 0.98)
                } else {
                    pal.muted
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                    std::thread::spawn(|| {
                        if let Ok(actual) = audio_mixer::toggle_mic_mute() {
                            if let Some(cell) = NOTCH_STATE.get() {
                                if let Ok(mut st) = cell.lock() {
                                    st.mic.muted = actual;
                                }
                            }
                        }
                    });
                })
                .child(if st.mic.muted { "Mic×" } else { "Mic" }),
        )
        .child(sound_pill(st, vol_pct, pal));

    row = row.child(right);
    row
}

fn sound_pill(st: &NotchState, vol_pct: u32, pal: GpuiPalette) -> gpui::Div {
    div()
        .px(px(7.0))
        .py(px(2.0))
        .rounded(px(7.0))
        .bg(pal.card)
        .hover(|s| s.bg(pal.card_hover))
        .cursor_pointer()
        .text_xs()
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(if st.master_muted {
            hsla(0.0, 0.85, 0.62, 0.96)
        } else {
            pal.fg
        })
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
            if let Some(cell) = NOTCH_STATE.get() {
                if let Ok(mut st) = cell.lock() {
                    st.master_muted = !st.master_muted;
                    let (v, m) = (st.master_vol, st.master_muted);
                    VOLUME_WORKER.submit((v, m), |(vol, muted)| {
                        let _ = audio_mixer::set_session_volume(0, true, vol, muted);
                    });
                }
            }
        })
        .on_scroll_wheel(|ev: &ScrollWheelEvent, _, cx| {
            cx.stop_propagation();
            let dy = match ev.delta {
                gpui::ScrollDelta::Lines(p) => (p.y * 40.0).round() as i16,
                gpui::ScrollDelta::Pixels(p) => (f32::from(p.y) * 2.0).round() as i16,
            };
            if dy == 0 {
                return;
            }
            if let Some(cell) = NOTCH_STATE.get() {
                if let Ok(mut st) = cell.lock() {
                    let (nv, nm) = step_volume_from_wheel(st.master_vol, st.master_muted, dy);
                    st.master_vol = nv;
                    st.master_muted = nm;
                    VOLUME_WORKER.submit((nv, nm), |(vol, muted)| {
                        let _ = audio_mixer::set_session_volume(0, true, vol, muted);
                    });
                }
            }
        })
        .child(format!("Vol {}%", vol_pct))
}

fn render_header_tabs(st: &NotchState, pal: GpuiPalette) -> gpui::Div {
    let mut tabs = vec![(NotchTab::Media, "Media"), (NotchTab::Shelf, "Shelf")];
    if st.cfg.prayer_enabled {
        tabs.push((NotchTab::Prayer, "Prayer"));
    }
    tabs.push((NotchTab::Focus, "Focus"));

    let vol_pct = if st.master_muted {
        0
    } else {
        (st.master_vol * 100.0).round() as u32
    };

    let mut left = div().flex().flex_row().items_center().gap(px(5.0));
    for (tab, label) in tabs {
        let active = st.tab == tab;
        left = left.child(
            div()
                .px(px(10.0))
                .py(px(4.0))
                .rounded(px(8.0))
                .bg(if active { pal.accent } else { pal.card })
                .hover(|s| if active { s } else { s.bg(pal.card_hover) })
                .cursor_pointer()
                .text_xs()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(if active { gpui::white() } else { pal.fg })
                .on_mouse_down(MouseButton::Left, move |_, _, _| {
                    if let Some(cell) = NOTCH_STATE.get() {
                        if let Ok(mut st) = cell.lock() {
                            st.tab = tab;
                        }
                    }
                })
                .child(label),
        );
    }

    div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .child(left)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(sound_pill(st, vol_pct, pal))
                .child(
                    div()
                        .px(px(10.0))
                        .py(px(4.0))
                        .rounded(px(8.0))
                        .bg(pal.accent)
                        .hover(|s| s.opacity(0.88))
                        .cursor_pointer()
                        .text_xs()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(gpui::white())
                        .on_mouse_down(MouseButton::Left, |_, _, _| {
                            let (px_x, px_y) = NOTCH_STATE
                                .get()
                                .and_then(|c| c.lock().ok())
                                .map(|st| {
                                    let mon = monitor_rect_for_config(&st.cfg, false);
                                    (mon.left + (mon.right - mon.left) / 2, mon.top + 48)
                                })
                                .unwrap_or((600, 48));
                            if let Some(cb) = ON_OPEN_POPOVER.get() {
                                cb(px_x, px_y);
                            }
                        })
                        .child("Controls"),
                ),
        )
}

fn render_media_tab(st: &NotchState, pal: GpuiPalette) -> gpui::Div {
    let title = if st.media.title.is_empty() {
        "No Active Media".to_string()
    } else {
        st.media.title.clone()
    };
    let artist = if st.media.artist.is_empty() {
        "Play music or video on Windows".to_string()
    } else {
        st.media.artist.clone()
    };

    let art = if let Some(rimg) = st.art_img.as_ref() {
        div()
            .size(px(46.0))
            .rounded(px(10.0))
            .bg(pal.card)
            .border_1()
            .border_color(pal.border)
            .flex()
            .items_center()
            .justify_center()
            .child(img(rimg.clone()).size(px(42.0)).rounded(px(8.0)))
    } else {
        div()
            .size(px(46.0))
            .rounded(px(10.0))
            .bg(pal.card)
            .flex()
            .items_center()
            .justify_center()
            .text_base()
            .text_color(pal.muted)
            .child("♫")
    };

    let transport_btn = |lbl: &'static str, act: &'static str, primary: bool| {
        div()
            .px(px(if primary { 12.0 } else { 9.0 }))
            .py(px(6.0))
            .rounded(px(9.0))
            .bg(if primary { pal.accent } else { pal.card })
            .hover(|s| {
                if primary {
                    s.opacity(0.88)
                } else {
                    s.bg(pal.card_hover)
                }
            })
            .cursor_pointer()
            .text_xs()
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(if primary { gpui::white() } else { pal.fg })
            .on_mouse_down(MouseButton::Left, move |_, _, _| {
                std::thread::spawn(move || {
                    let _ = system_panels::media_control(act);
                });
            })
            .child(lbl)
    };

    let pos = effective_media_pos(st);
    let dur = st.media.duration_sec.max(0.0);
    let frac = if dur > 0.1 {
        (pos / dur).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };

    let mut lyrics_box = div()
        .w_full()
        .p(px(8.0))
        .rounded(px(10.0))
        .bg(pal.card)
        .flex()
        .flex_col()
        .items_center()
        .gap(px(2.0))
        .child(
            div()
                .text_xs()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(pal.muted)
                .child("Karaoke Mode"),
        );

    if !st.cfg.show_lyrics {
        lyrics_box = lyrics_box.child(
            div()
                .text_xs()
                .text_color(pal.muted)
                .child("Lyrics disabled in Settings"),
        );
    } else if !st.synced_lyrics.is_empty() {
        let (prev, cur, next) = active_karaoke_lines(&st.synced_lyrics, pos);
        if let Some(p) = prev {
            lyrics_box = lyrics_box.child(
                div()
                    .text_xs()
                    .text_color(pal.muted)
                    .child(p.to_string()),
            );
        }
        if let Some(c) = cur {
            lyrics_box = lyrics_box.child(
                div()
                    .text_xs()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(pal.fg)
                    .child(c.to_string()),
            );
        }
        if let Some(n) = next {
            lyrics_box = lyrics_box.child(
                div()
                    .text_xs()
                    .text_color(pal.muted)
                    .child(n.to_string()),
            );
        }
    } else if let Some(first_plain) = st.plain_lyrics.first() {
        lyrics_box = lyrics_box.child(
            div()
                .text_xs()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(pal.fg)
                .child(first_plain.clone()),
        );
    } else {
        let hint = if st.media.title.is_empty() {
            "Synced lyrics appear here while playing"
        } else {
            "No synced lyrics found for this track"
        };
        lyrics_box = lyrics_box.child(div().text_xs().text_color(pal.muted).child(hint));
    }

    div()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(10.0))
                        .min_w_0()
                        .child(art)
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .min_w_0()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(pal.fg)
                                        .truncate()
                                        .child(title),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(pal.muted)
                                        .truncate()
                                        .child(artist),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(5.0))
                        .child(transport_btn("Prev", "prev", false))
                        .child(transport_btn(
                            if st.media.is_playing { "Pause" } else { "Play" },
                            "toggle",
                            true,
                        ))
                        .child(transport_btn("Next", "next", false)),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .text_xs()
                        .text_color(pal.muted)
                        .child(format_mm_ss(pos)),
                )
                .child(
                    div()
                        .flex_1()
                        .h(px(5.0))
                        .rounded_full()
                        .bg(pal.card)
                        .overflow_hidden()
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, |ev, window, _| {
                            let scale = window.scale_factor().max(1.0);
                            let lx = f32::from(ev.position.x) * scale;
                            let f = ((lx - 54.0) / 332.0).clamp(0.0, 1.0);
                            if let Some(cell) = NOTCH_STATE.get() {
                                if let Ok(mut st) = cell.lock() {
                                    if st.media.duration_sec > 0.0 {
                                        let target = f as f64 * st.media.duration_sec;
                                        st.media.position_sec = target;
                                        st.media_synced_at = Instant::now();
                                        SCRUB_WORKER.submit(target, |p| {
                                            let _ = system_panels::seek_media_position(p);
                                        });
                                    }
                                }
                            }
                        })
                        .child(
                            div()
                                .h_full()
                                .w(gpui::relative(frac))
                                .rounded_full()
                                .bg(pal.accent),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(pal.muted)
                        .child(format_mm_ss(dur)),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(12.0))
                .child(slider_row(
                    if st.master_muted { "Mute" } else { "Vol" },
                    if st.master_muted { 0.0 } else { st.master_vol },
                    pal,
                    |f| {
                        if let Some(cell) = NOTCH_STATE.get() {
                            if let Ok(mut st) = cell.lock() {
                                st.master_vol = f;
                                st.master_muted = f <= 0.005;
                                VOLUME_WORKER.submit((f, st.master_muted), |(v, m)| {
                                    let _ = audio_mixer::set_session_volume(0, true, v, m);
                                });
                            }
                        }
                    },
                ))
                .child(slider_row(
                    "Sun",
                    st.brightness as f32 / 100.0,
                    pal,
                    |f| {
                        let pct = (f * 100.0).round() as u32;
                        if let Some(cell) = NOTCH_STATE.get() {
                            if let Ok(mut st) = cell.lock() {
                                st.brightness = pct;
                                BRIGHT_WORKER.submit(pct, |p| {
                                    let _ = system_panels::set_brightness(p);
                                });
                            }
                        }
                    },
                )),
        )
        .child(lyrics_box)
}

fn slider_row(
    label: &'static str,
    frac: f32,
    pal: GpuiPalette,
    on_set: impl Fn(f32) + 'static,
) -> gpui::Div {
    div()
        .flex_1()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .child(div().text_xs().text_color(pal.muted).child(label))
        .child(
            div()
                .flex_1()
                .py(px(6.0))
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, move |ev, window, _| {
                    let scale = window.scale_factor().max(1.0);
                    let lx = f32::from(ev.position.x) * scale;
                    let approx = if label == "Sun" {
                        ((lx - 260.0) / 150.0).clamp(0.0, 1.0)
                    } else {
                        ((lx - 44.0) / 150.0).clamp(0.0, 1.0)
                    };
                    on_set(approx);
                })
                .child(
                    div()
                        .w_full()
                        .h(px(6.0))
                        .rounded_full()
                        .bg(pal.card)
                        .overflow_hidden()
                        .child(
                            div()
                                .h_full()
                                .w(gpui::relative(frac.clamp(0.0, 1.0)))
                                .rounded_full()
                                .bg(pal.accent),
                        ),
                ),
        )
}

fn render_shelf_tab(st: &mut NotchState, pal: GpuiPalette) -> gpui::Div {
    let mut memo_card = div()
        .w_full()
        .p(px(8.0))
        .rounded(px(10.0))
        .bg(pal.card)
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(div().text_xs().font_weight(gpui::FontWeight::SEMIBOLD).text_color(pal.fg).child("Memo"))
                .child(
                    div()
                        .px(px(8.0))
                        .py(px(2.0))
                        .rounded(px(6.0))
                        .bg(pal.card_hover)
                        .hover(|s| s.bg(pal.accent))
                        .cursor_pointer()
                        .text_xs()
                        .text_color(pal.fg)
                        .on_mouse_down(MouseButton::Left, |_, _, _| {
                            std::thread::spawn(|| {
                                let Some(txt) = clipboard::read_clipboard_unicode_text() else {
                                    return;
                                };
                                let clean: String =
                                    txt.lines().next().unwrap_or("").trim().chars().take(80).collect();
                                if clean.is_empty() {
                                    return;
                                }
                                let ts = SystemTime::now()
                                    .duration_since(UNIX_EPOCH)
                                    .map(|d| d.as_millis())
                                    .unwrap_or(0);
                                let updated =
                                    NOTCH_STATE.get().and_then(|c| c.lock().ok()).map(|mut st| {
                                        st.cfg.memo_todos.insert(
                                            0,
                                            MemoTodoItem {
                                                id: format!("m-{}", ts),
                                                text: clean,
                                                done: false,
                                            },
                                        );
                                        st.cfg.clone()
                                    });
                                if let Some(cfg) = updated {
                                    let _ = config::save_config(&cfg);
                                    super::sync_native_widgets(&cfg);
                                }
                            });
                        })
                        .child("+ From Clip"),
                ),
        );

    let todos_len = st.cfg.memo_todos.len().min(3);
    if todos_len == 0 {
        memo_card = memo_card.child(
            div()
                .text_xs()
                .text_color(pal.muted)
                .child("No memo items yet — click + From Clip"),
        );
    } else {
        for i in 0..todos_len {
            let todo = &st.cfg.memo_todos[i];
            let done = todo.done;
            memo_card = memo_card.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .px(px(4.0))
                    .py(px(2.0))
                    .rounded(px(6.0))
                    .hover(|s| s.bg(pal.card_hover))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .cursor_pointer()
                            .on_mouse_down(MouseButton::Left, move |_, _, _| {
                                let updated =
                                    NOTCH_STATE.get().and_then(|c| c.lock().ok()).and_then(|mut st| {
                                        let item = st.cfg.memo_todos.get_mut(i)?;
                                        item.done = !item.done;
                                        Some(st.cfg.clone())
                                    });
                                if let Some(cfg) = updated {
                                    std::thread::spawn(move || {
                                        let _ = config::save_config(&cfg);
                                        super::sync_native_widgets(&cfg);
                                    });
                                }
                            })
                            .child(
                                div()
                                    .size(px(12.0))
                                    .rounded(px(3.0))
                                    .border_1()
                                    .border_color(if done {
                                        hsla(145.0 / 360.0, 0.72, 0.50, 0.96)
                                    } else {
                                        pal.muted
                                    })
                                    .bg(if done {
                                        hsla(145.0 / 360.0, 0.72, 0.50, 0.90)
                                    } else {
                                        gpui::transparent_black()
                                    }),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(if done { pal.muted } else { pal.fg })
                                    .child(todo.text.clone()),
                            ),
                    )
                    .child(
                        div()
                            .px(px(5.0))
                            .cursor_pointer()
                            .text_xs()
                            .text_color(pal.muted)
                            .hover(|s| s.text_color(hsla(0.0, 0.85, 0.62, 0.96)))
                            .on_mouse_down(MouseButton::Left, move |_, _, _| {
                                let updated =
                                    NOTCH_STATE.get().and_then(|c| c.lock().ok()).and_then(|mut st| {
                                        if i < st.cfg.memo_todos.len() {
                                            st.cfg.memo_todos.remove(i);
                                            Some(st.cfg.clone())
                                        } else {
                                            None
                                        }
                                    });
                                if let Some(cfg) = updated {
                                    std::thread::spawn(move || {
                                        let _ = config::save_config(&cfg);
                                        super::sync_native_widgets(&cfg);
                                    });
                                }
                            })
                            .child("×"),
                    ),
            );
        }
    }

    let copied = st.copied_until.map(|t| t > Instant::now()).unwrap_or(false);
    let mut clip_card = div()
        .w_full()
        .p(px(8.0))
        .rounded(px(10.0))
        .bg(pal.card)
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(
            div()
                .text_xs()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(if copied {
                    hsla(145.0 / 360.0, 0.75, 0.55, 0.98)
                } else {
                    pal.fg
                })
                .child(if copied {
                    "Clipboard · Copied!"
                } else {
                    "Clipboard"
                }),
        );

    let clip_count = st.clip_items.len().min(2);
    if clip_count == 0 {
        clip_card = clip_card.child(
            div()
                .text_xs()
                .text_color(pal.muted)
                .child("Copy text or screenshots to see history here"),
        );
    } else {
        for i in 0..clip_count {
            let item = st.clip_items[i].clone();
            let preview: String = item.content.replace('\n', " ").chars().take(54).collect();
            let thumb = if item.kind == "image" {
                ensure_cached_thumb(
                    &mut st.thumb_cache,
                    &item.id,
                    item.image_data_url.as_deref(),
                    None,
                )
            } else {
                None
            };
            let mut row = div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .px(px(6.0))
                .py(px(3.0))
                .rounded(px(6.0))
                .bg(pal.card)
                .hover(|s| s.bg(pal.card_hover))
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, move |_, _, _| {
                    let it = item.clone();
                    if let Some(cell) = NOTCH_STATE.get() {
                        if let Ok(mut st) = cell.lock() {
                            st.copied_until = Some(Instant::now() + Duration::from_secs(2));
                        }
                    }
                    std::thread::spawn(move || {
                        if it.kind == "image" {
                            if let Some(d) = it.image_data_url {
                                let _ = clipboard::write_clipboard_png_data_url(&d);
                            }
                        } else {
                            let _ = clipboard::write_clipboard_unicode_text(&it.content);
                        }
                    });
                });
            if let Some(t) = thumb {
                row = row.child(img(t).w(px(26.0)).h(px(18.0)).rounded(px(4.0)));
            }
            clip_card = clip_card.child(row.child(div().text_xs().text_color(pal.fg).child(preview)));
        }
    }

    let mut shelf_card = div()
        .w_full()
        .p(px(8.0))
        .rounded(px(10.0))
        .bg(pal.card)
        .flex()
        .flex_col()
        .gap(px(5.0))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(pal.fg)
                        .child("Shelf (Drop Files Here)"),
                )
                .when(!st.shelf_items.is_empty(), |d| {
                    d.child(
                        div()
                            .cursor_pointer()
                            .text_xs()
                            .text_color(pal.muted)
                            .hover(|s| s.text_color(pal.fg))
                            .on_mouse_down(MouseButton::Left, |_, _, _| {
                                if let Some(cell) = NOTCH_STATE.get() {
                                    if let Ok(mut st) = cell.lock() {
                                        st.shelf_items.clear();
                                    }
                                }
                                std::thread::spawn(|| shelf::save_shelf(&[]));
                            })
                            .child("Clear"),
                    )
                }),
        );

    let shelf_count = st.shelf_items.len().min(4);
    if shelf_count == 0 {
        shelf_card = shelf_card.child(
            div()
                .h(px(48.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(pal.border)
                .flex()
                .items_center()
                .justify_center()
                .text_xs()
                .text_color(pal.muted)
                .child("Drag files or images onto the Notch to store here"),
        );
    } else {
        let mut grid = div().flex().flex_row().gap(px(6.0));
        for i in 0..shelf_count {
            let item = st.shelf_items[i].clone();
            let file_arg = if item.is_image {
                Some(item.path.as_str())
            } else {
                None
            };
            let thumb = ensure_cached_thumb(
                &mut st.thumb_cache,
                &item.id,
                item.icon_data_url.as_deref(),
                file_arg,
            );
            let short: String = item.name.chars().take(12).collect();
            let path = item.path.clone();
            let mut tile = div()
                .flex_1()
                .relative()
                .p(px(5.0))
                .rounded(px(8.0))
                .bg(pal.card)
                .hover(|s| s.bg(pal.card_hover))
                .cursor_pointer()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(3.0))
                .on_mouse_down(MouseButton::Left, move |_, _, _| {
                    let p = path.clone();
                    std::thread::spawn(move || {
                        let _ = crate::dock_win::launch_path(&p, None);
                    });
                })
                .child(
                    div()
                        .absolute()
                        .top(px(2.0))
                        .right(px(4.0))
                        .text_xs()
                        .text_color(pal.muted)
                        .hover(|s| s.text_color(hsla(0.0, 0.85, 0.62, 0.96)))
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            cx.stop_propagation();
                            let saved =
                                NOTCH_STATE.get().and_then(|c| c.lock().ok()).and_then(|mut st| {
                                    if i < st.shelf_items.len() {
                                        st.shelf_items.remove(i);
                                        Some(st.shelf_items.clone())
                                    } else {
                                        None
                                    }
                                });
                            if let Some(items) = saved {
                                std::thread::spawn(move || shelf::save_shelf(&items));
                            }
                        })
                        .child("×"),
                );
            if let Some(t) = thumb {
                tile = tile.child(img(t).size(px(26.0)).rounded(px(5.0)));
            } else {
                tile = tile.child(div().text_xs().text_color(pal.muted).child("File"));
            }
            tile = tile.child(div().text_xs().text_color(pal.fg).child(short));
            grid = grid.child(tile);
        }
        shelf_card = shelf_card.child(grid);
    }

    div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(memo_card)
        .child(clip_card)
        .child(shelf_card)
}

fn render_prayer_tab(st: &NotchState, pal: GpuiPalette) -> gpui::Div {
    let Some(pr) = st.prayer.as_ref() else {
        return div()
            .p(px(20.0))
            .flex()
            .items_center()
            .justify_center()
            .text_sm()
            .text_color(pal.muted)
            .child("Prayer Times unavailable");
    };

    let headline = format!(
        "{} {} ({} remaining)",
        pr.next_name,
        pr.next_time_label,
        format_hh_mm_ss(pr.remaining_secs)
    );

    let mut pills = div().flex().flex_row().gap(px(6.0));
    for entry in &pr.prayers {
        pills = pills.child(
            div()
                .flex_1()
                .p(px(6.0))
                .rounded(px(9.0))
                .bg(if entry.is_next { pal.accent } else { pal.card })
                .flex()
                .flex_col()
                .items_center()
                .gap(px(2.0))
                .child(
                    div()
                        .text_xs()
                        .text_color(if entry.is_next { gpui::white() } else { pal.muted })
                        .child(entry.name),
                )
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(if entry.is_next { gpui::white() } else { pal.fg })
                        .child(entry.time_label.clone()),
                ),
        );
    }

    div()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .p(px(10.0))
                .rounded(px(12.0))
                .bg(pal.card)
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .text_xs()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(pal.muted)
                        .child(format!("Prayer Times · {}", st.cfg.prayer_city)),
                )
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(pal.fg)
                        .child(headline),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(pal.muted)
                        .child(pr.hijri_label.clone()),
                )
                .child(
                    div()
                        .mt(px(4.0))
                        .w_full()
                        .h(px(6.0))
                        .rounded_full()
                        .bg(pal.card_hover)
                        .overflow_hidden()
                        .child(
                            div()
                                .h_full()
                                .w(gpui::relative(pr.progress.clamp(0.04, 1.0)))
                                .rounded_full()
                                .bg(hsla(145.0 / 360.0, 0.72, 0.50, 0.94)),
                        ),
                ),
        )
        .child(pills)
}

fn render_focus_tab(st: &NotchState, pal: GpuiPalette) -> gpui::Div {
    let left = st.focus.left_sec();
    let rem = format!("{:02}:{:02}", left / 60, left % 60);
    let act_lbl = if st.focus.is_running() {
        "Pause"
    } else {
        "Start"
    };

    let mut presets = div().flex().flex_row().items_center().gap(px(6.0));
    for mins in [5u32, 15, 25, 45] {
        presets = presets.child(
            div()
                .px(px(10.0))
                .py(px(6.0))
                .rounded(px(8.0))
                .bg(pal.card)
                .hover(|s| s.bg(pal.card_hover))
                .cursor_pointer()
                .text_xs()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(pal.fg)
                .on_mouse_down(MouseButton::Left, move |_, _, _| {
                    if let Some(cell) = NOTCH_STATE.get() {
                        if let Ok(mut st) = cell.lock() {
                            st.focus = FocusTimerState::Idle {
                                total_sec: mins * 60,
                            };
                            st.last_focus_tick = Instant::now();
                        }
                    }
                })
                .child(format!("{}m", mins)),
        );
    }

    let stats = st.sys_stats;
    div()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_2xl()
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_color(pal.fg)
                        .child(rem),
                )
                .child(
                    div()
                        .px(px(10.0))
                        .py(px(5.0))
                        .rounded(px(8.0))
                        .bg(pal.card)
                        .text_xs()
                        .text_color(pal.muted)
                        .child(format!(
                            "CPU {}% · RAM {}% ({:.1}/{:.0} GB)",
                            stats.cpu_percent, stats.ram_percent, stats.ram_used_gb, stats.ram_total_gb
                        )),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .px(px(16.0))
                        .py(px(6.0))
                        .rounded(px(8.0))
                        .bg(hsla(145.0 / 360.0, 0.56, 0.44, 0.90))
                        .hover(|s| s.opacity(0.90))
                        .cursor_pointer()
                        .text_xs()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(gpui::white())
                        .on_mouse_down(MouseButton::Left, |_, _, _| {
                            if let Some(cell) = NOTCH_STATE.get() {
                                if let Ok(mut st) = cell.lock() {
                                    st.focus = st.focus.toggle_start_pause();
                                    st.last_focus_tick = Instant::now();
                                }
                            }
                        })
                        .child(act_lbl),
                )
                .child(
                    div()
                        .px(px(14.0))
                        .py(px(6.0))
                        .rounded(px(8.0))
                        .bg(pal.card)
                        .hover(|s| s.bg(pal.card_hover))
                        .cursor_pointer()
                        .text_xs()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(pal.fg)
                        .on_mouse_down(MouseButton::Left, |_, _, _| {
                            if let Some(cell) = NOTCH_STATE.get() {
                                if let Ok(mut st) = cell.lock() {
                                    st.focus = st.focus.reset();
                                    st.last_focus_tick = Instant::now();
                                }
                            }
                        })
                        .child("Reset"),
                )
                .child(presets),
        )
}

pub fn open_gpui_notch(
    cx: &mut App,
    cfg: AppConfig,
    on_open_popover: impl Fn(i32, i32) + Send + Sync + 'static,
) {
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
            cur_h: 34.0,
            tab: NotchTab::Media,
            media: MediaState::default(),
            media_synced_at: Instant::now(),
            art_img: None,
            synced_lyrics: Vec::new(),
            plain_lyrics: Vec::new(),
            last_track_key: String::new(),
            focus: FocusTimerState::Idle { total_sec: 25 * 60 },
            last_focus_tick: Instant::now(),
            mic: MicStatus::default(),
            master_vol: 0.5,
            master_muted: false,
            brightness: 70,
            sys_stats: SystemStats::default(),
            last_clip_seq: clipboard::clipboard_sequence_number(),
            clip_items: clipboard::load_history(),
            shelf_items: shelf::load_shelf(),
            thumb_cache: HashMap::new(),
            prayer: current_prayer_snapshot(&cfg),
            copied_until: None,
            collapse_deadline: None,
            poll_tick: 0,
            cfg_gen: 0,
            toggle_gen: 0,
            last_rect: (0, 0, 0, 0, false),
            hwnd: None,
        })
    });

    std::thread::spawn(|| loop {
        poll_background();
        std::thread::sleep(Duration::from_millis(850));
    });

    let mon = monitor_rect_for_config(&cfg, false);
    let is_island = cfg.notch_style == "island";
    let win_x = mon.left + ((mon.right - mon.left) - WIN_W) / 2;
    let win_y = if is_island { mon.top + 10 } else { mon.top };

    let opts = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            Point::new(px(win_x as f32), px(win_y as f32)),
            Size::new(px(WIN_W as f32), px(48.0)),
        ))),
        titlebar: None,
        window_background: WindowBackgroundAppearance::Transparent,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        ..Default::default()
    };

    if let Ok(handle) = cx.open_window(opts, |window, cx| {
        if let Some(hwnd) = configure_overlay_hwnd(window, "Anti-Bar Notch") {
            if let Some(cell) = NOTCH_STATE.get() {
                if let Ok(mut st) = cell.lock() {
                    st.hwnd = Some(hwnd);
                    st.last_rect = (win_x, win_y, WIN_W, 48, cfg.notch_enabled);
                }
            }
            sync_overlay_rect(hwnd, win_x, win_y, WIN_W, 48, cfg.notch_enabled);
        }
        cx.new(|_| GpuiNotchView {
            last_frame: Instant::now(),
        })
    }) {
        cx.spawn(async move |cx| loop {
            cx.background_executor()
                .timer(Duration::from_millis(24))
                .await;
            let _ = handle.update(cx, |_, _, cx| cx.notify());
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn focus_timer_state_transitions() {
        let idle = FocusTimerState::Idle { total_sec: 1500 };
        let running = idle.toggle_start_pause();
        assert!(running.is_running());
        assert_eq!(running.left_sec(), 1500);
        let ticked = running.tick_one_sec();
        assert_eq!(ticked.left_sec(), 1499);
        let paused = ticked.toggle_start_pause();
        assert!(!paused.is_running());
        assert_eq!(paused.left_sec(), 1499);
        let reset = paused.reset();
        assert_eq!(reset.left_sec(), 1500);
    }

    #[test]
    fn karaoke_line_window_matches_timestamp() {
        let lines = vec![
            LyricLine {
                time_sec: 10.0,
                text: "First".into(),
            },
            LyricLine {
                time_sec: 20.0,
                text: "Second".into(),
            },
            LyricLine {
                time_sec: 30.0,
                text: "Third".into(),
            },
        ];
        assert_eq!(
            active_karaoke_lines(&lines, 5.0),
            (None, Some("First"), Some("Second"))
        );
        assert_eq!(
            active_karaoke_lines(&lines, 21.0),
            (Some("First"), Some("Second"), Some("Third"))
        );
        assert_eq!(
            active_karaoke_lines(&lines, 40.0),
            (Some("Second"), Some("Third"), None)
        );
    }

    #[test]
    fn click_guard_blocks_cancelled_drag() {
        assert!(!should_handle_click(None, HitId::PlayBtn, true));
        assert!(!should_handle_click(None, HitId::PlayBtn, false));
        assert!(!should_handle_click(Some(HitId::PrevBtn), HitId::PlayBtn, false));
        assert!(should_handle_click(Some(HitId::PlayBtn), HitId::PlayBtn, false));
    }

    #[test]
    fn wheel_steps_master_volume() {
        assert_eq!(step_volume_from_wheel(0.50, false, 120), (0.52, false));
        assert_eq!(step_volume_from_wheel(0.50, false, -120), (0.48, false));
        assert_eq!(step_volume_from_wheel(0.01, false, -120), (0.0, true));
        assert_eq!(step_volume_from_wheel(0.40, true, 120), (0.02, false));
    }
}
