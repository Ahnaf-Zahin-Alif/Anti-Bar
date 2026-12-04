use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HijriDate {
    pub day: u8,
    pub month: u8,
    pub month_name: &'static str,
    pub year: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrayerEntry {
    pub name: &'static str,
    pub time_label: String,
    pub minutes_from_midnight: i32,
    pub is_next: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrayerSnapshot {
    pub hijri_label: String,
    pub next_name: &'static str,
    pub next_time_label: String,
    pub remaining_secs: u64,
    pub progress: f32,
    pub prayers: Vec<PrayerEntry>,
}

const HIJRI_MONTHS: [&str; 12] = [
    "Muharram",
    "Safar",
    "Rabi' al-Awwal",
    "Rabi' al-Thani",
    "Jumada al-Awwal",
    "Jumada al-Thani",
    "Rajab",
    "Sha'ban",
    "Ramadan",
    "Shawwal",
    "Dhu al-Qi'dah",
    "Dhu al-Hijjah",
];

fn julian_day(year: i32, month: u32, day: u32) -> i64 {
    let mut y = year as i64;
    let mut m = month as i64;
    if m <= 2 {
        y -= 1;
        m += 12;
    }
    let a = y.div_euclid(100);
    let b = 2 - a + a.div_euclid(4);
    ((365.25 * (y + 4716) as f64).floor() as i64)
        + ((30.6001 * (m + 1) as f64).floor() as i64)
        + day as i64
        + b
        - 1524
}

/// Converts a proleptic Gregorian calendar date to tabular Islamic (Hijri) date.
pub fn gregorian_to_hijri(year: i32, month: u32, day: u32) -> HijriDate {
    let jd = julian_day(year, month, day);
    let l = jd - 1948440 + 10632;
    let n = (l - 1).div_euclid(10631);
    let l = l - 10631 * n + 354;
    let j = (10985 - l).div_euclid(5316) * (50 * l).div_euclid(17719)
        + l.div_euclid(5670) * (43 * l).div_euclid(15238);
    let l = l - (30 - j).div_euclid(15) * (17719 * j).div_euclid(50)
        - j.div_euclid(16) * (15238 * j).div_euclid(43)
        + 29;
    let m = (24 * l).div_euclid(709);
    let d = l - (709 * m).div_euclid(24);
    let y = 30 * n + j - 30;
    let month_idx = ((m - 1).clamp(0, 11)) as usize;
    HijriDate {
        day: d.clamp(1, 30) as u8,
        month: (month_idx + 1) as u8,
        month_name: HIJRI_MONTHS[month_idx],
        year: y as i32,
    }
}

#[derive(Debug, Clone, Copy)]
struct MethodAngles {
    fajr: f64,
    isha_deg: Option<f64>,
    isha_min_after_maghrib: Option<f64>,
}

fn method_angles(method: &str) -> MethodAngles {
    match method {
        "ISNA" => MethodAngles {
            fajr: 15.0,
            isha_deg: Some(15.0),
            isha_min_after_maghrib: None,
        },
        "MWL" => MethodAngles {
            fajr: 18.0,
            isha_deg: Some(17.0),
            isha_min_after_maghrib: None,
        },
        "Egyptian" => MethodAngles {
            fajr: 19.5,
            isha_deg: Some(17.5),
            isha_min_after_maghrib: None,
        },
        "UmmAlQura" => MethodAngles {
            fajr: 18.5,
            isha_deg: None,
            isha_min_after_maghrib: Some(90.0),
        },
        _ => MethodAngles {
            // Karachi default
            fajr: 18.0,
            isha_deg: Some(18.0),
            isha_min_after_maghrib: None,
        },
    }
}

fn sun_decl_and_eqt(jd: f64) -> (f64, f64) {
    let d = jd - 2451545.0;
    let g = (357.529 + 0.98560028 * d).to_radians();
    let q = (280.459 + 0.98564736 * d).rem_euclid(360.0);
    let l = (q + 1.915 * g.sin() + 0.020 * (2.0 * g).sin()).to_radians();
    let e = (23.439 - 0.00000036 * d).to_radians();
    let ra = (e.cos() * l.sin()).atan2(l.cos()).to_degrees() / 15.0;
    let ra = ra.rem_euclid(24.0);
    let decl = (e.sin() * l.sin()).asin();
    let mut eqt = q / 15.0 - ra;
    if eqt > 12.0 {
        eqt -= 24.0;
    } else if eqt < -12.0 {
        eqt += 24.0;
    }
    (decl, eqt)
}

fn hour_angle_hours(lat_rad: f64, decl: f64, angle_deg: f64) -> Option<f64> {
    let top = -angle_deg.to_radians().sin() - lat_rad.sin() * decl.sin();
    let bot = lat_rad.cos() * decl.cos();
    if bot.abs() < 1e-6 {
        return None;
    }
    let cos_ha = (top / bot).clamp(-1.0, 1.0);
    Some(cos_ha.acos().to_degrees() / 15.0)
}

/// Computes daily prayer times in minutes since local midnight for `(Fajr, Dhuhr, Asr, Maghrib, Isha)`.
pub fn compute_daily_minutes(
    year: i32,
    month: u32,
    day: u32,
    lat: f64,
    lon: f64,
    tz_offset_hours: f64,
    method: &str,
) -> [i32; 5] {
    let jd = julian_day(year, month, day) as f64 - lon / 360.0;
    let (decl, eqt) = sun_decl_and_eqt(jd);
    let lat_rad = lat.clamp(-65.0, 65.0).to_radians();
    let angles = method_angles(method);

    let dhuhr_hr = 12.0 + tz_offset_hours - lon / 15.0 - eqt;
    let fajr_ha = hour_angle_hours(lat_rad, decl, angles.fajr).unwrap_or(5.5);
    let sunset_ha = hour_angle_hours(lat_rad, decl, 0.833).unwrap_or(6.0);

    let asr_shadow = 1.0 + (lat_rad - decl).abs().tan();
    let asr_alt_deg = (1.0 / asr_shadow).atan().to_degrees();
    let asr_ha = hour_angle_hours(lat_rad, decl, -asr_alt_deg).unwrap_or(3.5);

    let fajr_hr = dhuhr_hr - fajr_ha;
    let asr_hr = dhuhr_hr + asr_ha;
    let maghrib_hr = dhuhr_hr + sunset_ha;
    let isha_hr = match (angles.isha_deg, angles.isha_min_after_maghrib) {
        (Some(deg), _) => dhuhr_hr + hour_angle_hours(lat_rad, decl, deg).unwrap_or(7.2),
        (None, Some(mins)) => maghrib_hr + mins / 60.0,
        _ => dhuhr_hr + 7.2,
    };

    let to_min = |h: f64| -> i32 { (h * 60.0).round().clamp(0.0, 1439.0) as i32 };
    [
        to_min(fajr_hr),
        to_min(dhuhr_hr),
        to_min(asr_hr),
        to_min(maghrib_hr),
        to_min(isha_hr),
    ]
}

pub fn format_minutes(minutes: i32, use_12h: bool) -> String {
    let m = minutes.rem_euclid(1440);
    let h24 = m / 60;
    let mm = m % 60;
    if use_12h {
        let period = if h24 >= 12 { "PM" } else { "AM" };
        let h12 = match h24 % 12 {
            0 => 12,
            v => v,
        };
        format!("{}:{:02} {}", h12, mm, period)
    } else {
        format!("{:02}:{:02}", h24, mm)
    }
}

pub fn prayer_snapshot_at(
    year: i32,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    second: u32,
    lat: f64,
    lon: f64,
    tz_offset_hours: f64,
    method: &str,
    use_12h: bool,
) -> PrayerSnapshot {
    let names = ["Fajr", "Dhuhr", "Asr", "Maghrib", "Isha"];
    let mins = compute_daily_minutes(year, month, day, lat, lon, tz_offset_hours, method);
    let now_sec = (hour * 3600 + minute * 60 + second) as i32;

    let mut next_idx = None;
    for (i, &pm) in mins.iter().enumerate() {
        if pm * 60 > now_sec {
            next_idx = Some(i);
            break;
        }
    }

    let (next_i, prev_sec, target_sec) = match next_idx {
        Some(i) => {
            let prev = if i == 0 {
                mins[4] * 60 - 86400
            } else {
                mins[i - 1] * 60
            };
            (i, prev, mins[i] * 60)
        }
        None => (0, mins[4] * 60, mins[0] * 60 + 86400),
    };

    let span = (target_sec - prev_sec).max(1) as f32;
    let elapsed = (now_sec - prev_sec).clamp(0, target_sec - prev_sec) as f32;
    let remaining_secs = (target_sec - now_sec).max(0) as u64;

    let hijri = gregorian_to_hijri(year, month, day);
    let hijri_label = format!("Hijri: {} {} {} AH", hijri.day, hijri.month_name, hijri.year);

    let prayers = names
        .iter()
        .enumerate()
        .map(|(i, &name)| PrayerEntry {
            name,
            time_label: format_minutes(mins[i], use_12h),
            minutes_from_midnight: mins[i],
            is_next: i == next_i,
        })
        .collect();

    PrayerSnapshot {
        hijri_label,
        next_name: names[next_i],
        next_time_label: format_minutes(mins[next_i], use_12h),
        remaining_secs,
        progress: (elapsed / span).clamp(0.0, 1.0),
        prayers,
    }
}

#[cfg(windows)]
pub fn local_tz_offset_hours() -> f64 {
    use windows::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};
    unsafe {
        let mut tzi = TIME_ZONE_INFORMATION::default();
        let mode = GetTimeZoneInformation(&mut tzi);
        let bias = match mode {
            2 => tzi.Bias + tzi.DaylightBias,
            1 => tzi.Bias + tzi.StandardBias,
            _ => tzi.Bias,
        };
        -(bias as f64) / 60.0
    }
}

#[cfg(not(windows))]
pub fn local_tz_offset_hours() -> f64 {
    0.0
}

pub fn preset_coords(city: &str) -> Option<(&'static str, f64, f64, &'static str)> {
    match city {
        "Dhaka" => Some(("Dhaka", 23.8103, 90.4125, "Karachi")),
        "Makkah" => Some(("Makkah", 21.4225, 39.8262, "UmmAlQura")),
        "Madinah" => Some(("Madinah", 24.4672, 39.6112, "UmmAlQura")),
        "Istanbul" => Some(("Istanbul", 41.0082, 28.9784, "MWL")),
        "London" => Some(("London", 51.5072, -0.1276, "MWL")),
        "New York" => Some(("New York", 40.7128, -74.0060, "ISNA")),
        "Dubai" => Some(("Dubai", 25.2048, 55.2708, "UmmAlQura")),
        "Cairo" => Some(("Cairo", 30.0444, 31.2357, "Egyptian")),
        "Kuala Lumpur" => Some(("Kuala Lumpur", 3.1390, 101.6869, "MWL")),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hijri_conversion_valid_range() {
        let h = gregorian_to_hijri(2026, 11, 28);
        assert_eq!(h.year, 1448);
        assert!((1..=12).contains(&h.month));
        assert!((1..=30).contains(&h.day));
    }

    #[test]
    fn dhaka_prayer_order_and_countdown() {
        let snap = prayer_snapshot_at(2026, 11, 28, 11, 0, 0, 23.8103, 90.4125, 6.0, "Karachi", true);
        let mins: Vec<i32> = snap.prayers.iter().map(|p| p.minutes_from_midnight).collect();
        assert!(mins.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(snap.next_name, "Dhuhr");
        assert!(snap.remaining_secs > 0 && snap.remaining_secs < 7200);
        assert!(snap.progress >= 0.0 && snap.progress <= 1.0);
    }

    #[test]
    fn post_isha_midnight_wrap_and_western_lon() {
        let wrap = prayer_snapshot_at(2026, 11, 28, 23, 55, 0, 23.8103, 90.4125, 6.0, "Karachi", false);
        assert_eq!(wrap.next_name, "Fajr");
        assert!(wrap.remaining_secs > 0 && wrap.remaining_secs <= 86400);
        assert!(wrap.progress >= 0.0 && wrap.progress <= 1.0);

        let ny = prayer_snapshot_at(2026, 11, 28, 11, 0, 0, 40.7128, -74.0060, -5.0, "ISNA", true);
        let ny_mins: Vec<i32> = ny.prayers.iter().map(|p| p.minutes_from_midnight).collect();
        assert!(ny_mins.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(ny.next_name, "Dhuhr");
    }
}
