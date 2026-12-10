// Demo mode (--demo, --snapshot): made-up monitors, a fixed clock and the frames of the README animation.
// Nothing here talks to a real monitor: every demo monitor is a FakeMonitor, the one without DDC/CI always fails.

use crate::logic::day_from_date;
use crate::monitors::{sort_by_layout, FakeMonitor, Layout, MonitorInfo};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, OnceLock};

/// Default clock of the demo: 19:45 on 15 January 2026 (the evening plan reads "from 20:30 ...").
pub const DEFAULT_TIME_MIN: i32 = 19 * 60 + 45;
const DATE: (i32, u32, u32) = (2026, 1, 15);

/// Number of the last animation frame (`--demo-frame 0..=LAST_FRAME`).
pub const LAST_FRAME: u8 = 15;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Demo {
    /// 2, 3 or 4 made-up monitors.
    pub monitors: usize,
    /// Animation frame, None = the plain demo. A fraction blends the two key frames around it (4.5 is half way
    /// between 4 and 5), so the README animation can move smoothly.
    pub frame: Option<f32>,
    /// Clock in minutes after midnight.
    pub time_min: i32,
    /// `--real-layout`: the rectangles of this PC (read only, `monitors::read_layouts`) with made-up names and brightness.
    pub real_layout: bool,
    /// `--demo-night-error`: the made-up registry has no Night light values (the row shows the error state).
    pub night_error: bool,
}

impl Default for Demo {
    fn default() -> Demo {
        Demo { monitors: 3, frame: None, time_min: DEFAULT_TIME_MIN, real_layout: false, night_error: false }
    }
}

static DEMO: OnceLock<Demo> = OnceLock::new();
/// Seconds since 1. 1. 1970 of the fixed demo clock; 0 = the real clock (normal mode).
static CLOCK_S: AtomicI64 = AtomicI64::new(0);

/// Sets the demo for this process (once, before the window starts) and fixes the clock.
pub fn start(d: Demo) {
    let _ = DEMO.set(d);
    CLOCK_S.store(clock_s(d.time_min), Ordering::SeqCst);
}

/// The demo of this process (default if `start` was not called).
pub fn get() -> Demo {
    DEMO.get().copied().unwrap_or_default()
}

/// The fixed demo clock, None in normal mode.
pub fn fixed_clock_s() -> Option<i64> {
    let t = CLOCK_S.load(Ordering::SeqCst);
    (t != 0).then_some(t)
}

fn clock_s(time_min: i32) -> i64 {
    day_from_date(DATE.0, DATE.1, DATE.2) * 86_400 + time_min as i64 * 60
}

/// "HH:MM" to minutes after midnight.
pub fn parse_time(s: &str) -> Option<i32> {
    let (h, m) = s.split_once(':')?;
    let (h, m) = (h.parse::<i32>().ok()?, m.parse::<i32>().ok()?);
    ((0..24).contains(&h) && (0..60).contains(&m) && m.to_string().len() <= 2).then_some(h * 60 + m)
}

/// What a frame of the animation shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame {
    /// Added to the brightness of every monitor with DDC/CI (the differences between them stay).
    pub shift: i32,
    pub evening: bool,
    /// Windows Night light on with this strength (0 to 100 %).
    pub night: Option<i32>,
    pub settings: bool,
}

/// Brightness shift of the key frames 0 to 9: rest, the main slider down to 40/25 and to the edge 15/0 (frame 8),
/// back at rest in frame 9, so frames between 8 and 9 slide back up instead of jumping.
const SHIFT: [i32; 10] = [0, 0, 0, 0, -8, -15, -23, -30, -55, 0];
/// Night light strength of the key frames 12 to 14. It turns on at 50 %, the strength the demo panel shows while it is off
/// (`NIGHT_DEMO_STRENGTH`), so switching it on does not jump, and then gets warmer.
const NIGHT: [i32; 3] = [NIGHT_DEMO_STRENGTH as i32, 65, 80];
/// Strength of the made-up Windows Night light of the demo.
pub const NIGHT_DEMO_STRENGTH: u8 = 50;

/// Linear blend of key values at position `x` (0 = the first key, past the end = the last one).
fn blend(keys: &[i32], x: f32) -> f32 {
    let last = keys.len() - 1;
    if x <= 0.0 {
        return keys[0] as f32;
    }
    if x >= last as f32 {
        return keys[last] as f32;
    }
    let i = x.floor() as usize;
    let f = x - i as f32;
    keys[i] as f32 + (keys[i + 1] - keys[i]) as f32 * f
}

/// Frames 0 to 3 rest, 4 to 7 the main slider goes down to 40/25, 8 to the edge 15/0, 9 back at rest and evening
/// dimming on (stays on up to 14), 12 to 14 night light 50, 65, 80 %, 15 the settings. A fraction blends the
/// brightness and the strength of the key frames around it; switches change at the key frame.
pub fn frame(k: f32) -> Frame {
    let k = if k.is_finite() { k.clamp(0.0, LAST_FRAME as f32) } else { 0.0 };
    let settings = k >= LAST_FRAME as f32;
    let shift = blend(&SHIFT, k).round() as i32;
    let night = (k >= 12.0 && !settings).then(|| blend(&NIGHT, k - 12.0).round() as i32);
    Frame { shift, evening: k >= 9.0 && !settings, night, settings }
}

struct Made {
    model: &'static str,
    layout: Layout,
    brightness: Option<i32>,
}

fn made_up(n: usize) -> Vec<Made> {
    let l = |x, y, w, h, primary| Layout { x, y, w, h, primary };
    let mut v = vec![
        Made { model: "Studio 27", layout: l(0, 0, 2560, 1440, true), brightness: Some(70) },
        Made { model: "Office 24", layout: l(-1080, -240, 1080, 1920, false), brightness: Some(55) },
        Made { model: "Laptop panel", layout: l(640, 1440, 1920, 1200, false), brightness: None },
        Made { model: "Side 24", layout: l(2560, 0, 1920, 1080, false), brightness: Some(80) },
    ];
    match n {
        2 => v.truncate(2),
        4 => {}
        _ => v.truncate(3),
    }
    v
}

/// Made-up monitors on given rectangles (`--real-layout`): "Display N", brightness 70, 55, 80, 40, ... , all with DDC/CI.
fn on_layouts(layouts: &[Layout]) -> Vec<Made> {
    const NAMES: [&str; 8] = ["Display 1", "Display 2", "Display 3", "Display 4", "Display 5", "Display 6", "Display 7", "Display 8"];
    const LEVELS: [i32; 4] = [70, 55, 80, 40];
    layouts.iter().take(NAMES.len()).enumerate().map(|(i, l)| Made { model: NAMES[i], layout: *l, brightness: Some(LEVELS[i % LEVELS.len()]) }).collect()
}

/// The made-up monitors of a demo, sorted by layout. The one without DDC/CI fails every read and write.
pub fn monitors(d: Demo) -> Vec<MonitorInfo> {
    let made = if d.real_layout { on_layouts(&crate::monitors::read_layouts().into_iter().map(|(_, l)| l).collect::<Vec<_>>()) } else { made_up(d.monitors) };
    from_made(made, d)
}

fn from_made(made: Vec<Made>, d: Demo) -> Vec<MonitorInfo> {
    let shift = d.frame.map(|k| frame(k).shift).unwrap_or(0);
    let mut v: Vec<MonitorInfo> = made
        .into_iter()
        .enumerate()
        .map(|(i, m)| {
            let b = m.brightness.map(|b| (b + shift).clamp(0, 100));
            let fake = match b {
                Some(b) => FakeMonitor::new(b),
                None => FakeMonitor { no_ddc: true, ..Default::default() },
            };
            MonitorInfo {
                hmon: -(i as isize) - 1,
                layout: m.layout,
                device: format!(r"\\.\DISPLAY{}", i + 1),
                id: format!("DEMO{}", i + 1),
                model: m.model.to_string(),
                fake_brightness: Some(b.unwrap_or(0)),
                fake: Some(Arc::new(fake)),
            }
        })
        .collect();
    sort_by_layout(&mut v);
    v
}

/// Day (morning) levels of the demo: the brightness of every monitor with DDC/CI at rest.
pub fn day_levels(d: Demo) -> Vec<(String, i32)> {
    monitors(Demo { frame: None, ..d })
        .iter()
        .filter(|m| m.fake.as_ref().is_some_and(|f| !f.no_ddc))
        .filter_map(|m| m.fake_brightness.map(|b| (m.id.clone(), b)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_monitors_are_made_up_and_stable() {
        let a = monitors(Demo::default());
        let b = monitors(Demo::default());
        assert_eq!(a.len(), 3);
        let models: Vec<&str> = a.iter().map(|m| m.model.as_str()).collect();
        assert_eq!(models, vec!["Office 24", "Studio 27", "Laptop panel"]);
        assert_eq!(a.iter().map(|m| (&m.id, m.layout)).collect::<Vec<_>>(), b.iter().map(|m| (&m.id, m.layout)).collect::<Vec<_>>());
        assert_eq!(day_levels(Demo::default()), vec![("DEMO2".to_string(), 55), ("DEMO1".to_string(), 70)]);
        assert_eq!(monitors(Demo { monitors: 4, ..Demo::default() }).len(), 4);
        assert_eq!(monitors(Demo { monitors: 2, ..Demo::default() }).len(), 2);
        assert!(a.iter().all(|m| m.fake.is_some()), "a demo never opens a real monitor");
    }

    #[test]
    fn frames_keep_the_differences() {
        let at = |k| monitors(Demo { frame: Some(k), ..Demo::default() }).iter().map(|m| m.fake_brightness.unwrap()).collect::<Vec<_>>();
        assert_eq!(at(0.0), vec![55, 70, 0]);
        assert_eq!(at(7.0), vec![25, 40, 0]);
        assert_eq!(at(8.0), vec![0, 15, 0]);
        assert_eq!(at(9.0), vec![55, 70, 0]);
        assert!(frame(10.0).evening && frame(14.0).evening && !frame(8.0).evening && !frame(15.0).evening);
        assert_eq!((frame(12.0).night, frame(14.0).night), (Some(50), Some(80)));
        assert!(frame(15.0).settings && !frame(14.0).settings);
    }

    /// `--demo-frame 7.5` blends the key frames: brightness and strength move in small steps, never jump,
    /// and the night light turns on at the temperature the panel showed while it was off.
    #[test]
    fn fractions_blend_key_frames() {
        let at = |k| monitors(Demo { frame: Some(k), ..Demo::default() }).iter().map(|m| m.fake_brightness.unwrap()).collect::<Vec<_>>();
        assert_eq!(at(7.5), vec![12, 27, 0]);
        assert_eq!(at(8.5), vec![27, 42, 0]);
        assert_eq!(frame(4.5).shift, -12);
        assert_eq!(frame(12.5).night, Some(58));
        assert_eq!((frame(11.9).night, frame(12.0).night), (None, Some(NIGHT_DEMO_STRENGTH as i32)));
        // steps of 0.05 frame: at most 3 % brightness and 2 % strength per step, from rest to the end
        let mut x = 0.0f32;
        while x < 14.95 {
            let (a, b) = (frame(x), frame(x + 0.05));
            assert!((a.shift - b.shift).abs() <= 3, "brightness jumps at {x}: {} -> {}", a.shift, b.shift);
            if let (Some(p), Some(q)) = (a.night, b.night) {
                assert!((p - q).abs() <= 2, "strength jumps at {x}: {p} -> {q}");
            }
            x += 0.05;
        }
        // out of range and NaN clamp instead of panicking
        assert_eq!(frame(f32::NAN), frame(0.0));
        assert!(frame(99.0).settings);
    }

    /// `--real-layout` keeps the given rectangles (sorted by layout) and stays made up: fake monitors, no DDC/CI.
    #[test]
    fn real_layout_keeps_rectangles() {
        let l = |x, y, w, h, primary| Layout { x, y, w, h, primary };
        let rects = [l(0, 0, 3840, 2160, true), l(-1920, 300, 1920, 1080, false)];
        let v = from_made(on_layouts(&rects), Demo { real_layout: true, ..Demo::default() });
        assert_eq!(v.iter().map(|m| m.layout).collect::<Vec<_>>(), vec![rects[1], rects[0]]);
        assert_eq!(v.iter().map(|m| (m.model.as_str(), m.fake_brightness)).collect::<Vec<_>>(), vec![("Display 2", Some(55)), ("Display 1", Some(70))]);
        assert!(v.iter().all(|m| m.fake.as_ref().is_some_and(|f| !f.no_ddc)));
    }

    #[test]
    fn demo_clock() {
        assert_eq!(parse_time("19:45"), Some(1185));
        assert_eq!(parse_time("7:05"), Some(425));
        assert_eq!(parse_time("24:00"), None);
        assert_eq!(parse_time("x"), None);
        assert_eq!(clock_s(DEFAULT_TIME_MIN) % 86_400, 1185 * 60);
    }
}
