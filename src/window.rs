// Windows of the app: a hidden main window (tray icon, hotkeys, messages from monitor threads, evening timer, wake-up,
// monitor change), the panel at the icon, a small indicator like the volume one, and the settings window.
// Everything is drawn by GDI into an own bitmap (draw.rs). The UI thread never calls dxva2 (monitors.rs).
//
// Re-entrancy: functions to which Windows sends a message synchronously (ShowWindow, SetForegroundWindow, SetWindowPos,
// TrackPopupMenu, DestroyWindow) are called only after the App state is released (Effect), never while it is borrowed.
use crate::config::{
    self, Config, Hotkey, Loaded, HK_ALL_DOWN, HK_ALL_UP, HK_EVENING, HK_NIGHT, HK_ONE_DOWN, HK_ONE_UP, HOTKEY_COUNT, MOD_NOREPEAT, WHEEL_STEPS,
};
use crate::demo;
use crate::draw::{self, icon_font, mix, Bounds, Canvas, Font};
use crate::ffi::*;
use crate::i18n::{self, Lang, T};
use crate::logfile;
use crate::logic::{self, *};
use crate::monitors::{self, Layout, MonitorInfo, Worker, WM_DIM_ERROR, WM_DIM_READ, WM_DIM_WRITTEN};
use crate::night_light::{self, NightError, NightLight, NightStatus};
use crate::shortcut;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const WM_TRAY: u32 = WM_APP + 1;
/// Second start: show the panel of the first instance.
pub const WM_DIM_SHOW: u32 = WM_APP + 2;
const WM_DIM_WHEEL: u32 = WM_APP + 3;
const WM_DIM_HOOK_GONE: u32 = WM_APP + 4;
/// A thread watching the Night light registry keys: wParam 0 = a key changed, otherwise the watch ended (night_light::watch).
const WM_DIM_NIGHT: u32 = WM_APP + 13;

const T_PLAN: usize = 1;
const T_OSD: usize = 2;
const T_MONITORS: usize = 3;
const T_SNAPSHOT: usize = 4;
/// One-shot 3 s after start and after closing the panel, indicator or settings: trim the working set.
const T_TRIM: usize = 5;
/// One-shot 2 s after a failed write: retry the write.
const T_RETRY: usize = 6;
/// One-shot during a drag: deferred redraw (at most 60 frames per second).
const T_DRAW: usize = 7;
const SNAPSHOT_MS: u64 = 16;
/// One-shot during a strength drag or rapid click: deferred registry write (the last value wins).
/// While Night light is on, writes go at most every 200 ms for a live slider until the CloudStore stamp is 5 s ahead
/// of the clock, then at most once per second so the stamp stays bounded near the clock.
const T_NIGHT: usize = 8;
/// One-shot after the end of a strength drag: clears field 70 (live preview) without blocking the UI thread.
const T_NIGHT_CLEAR: usize = 9;
/// Every 16 ms while a switch knob slides (150 ms, only when Windows shows animations).
const T_ANIM: usize = 10;
const SWITCH_MS: u64 = 150;

/// Switches that slide: the evening (panel and settings), the Night light (panel), Start with Windows (settings).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Slide {
    Evening,
    Night,
    Startup,
}

/// Knob position of a sliding switch, 0 = off, 1 = on: ease out (cubic) over SWITCH_MS towards `to_on`.
fn switch_progress(elapsed_ms: u64, to_on: bool) -> f32 {
    let t = (elapsed_ms as f32 / SWITCH_MS as f32).clamp(0.0, 1.0);
    let e = 1.0 - (1.0 - t).powi(3);
    if to_on {
        e
    } else {
        1.0 - e
    }
}

/// Windows "Show animations in Windows" (SPI_GETCLIENTAREAANIMATION); unknown counts as on.
fn animations_on() -> bool {
    let mut on: BOOL = 1;
    let ok = unsafe { SystemParametersInfoW(0x1042, 0, &mut on as *mut BOOL as *mut std::ffi::c_void, 0) };
    ok == 0 || on != 0
}
const NIGHT_DRAG_MS: u64 = 200;
const NIGHT_SLOW_MS: u64 = 1000;
const NIGHT_MAX_AHEAD_S: u64 = 5;
/// Clearing the preview flag after a failure: tries in a row, one a second.
const NIGHT_CLEAR_TRIES: u8 = 5;

/// Wait time in ms before the next Night light settings write (0 = write now).
fn night_write_wait_ms(elapsed_ms: u64, stamp_ahead_s: u64, night_on: bool) -> u32 {
    let min_ms = if !night_on || stamp_ahead_s >= NIGHT_MAX_AHEAD_S { NIGHT_SLOW_MS } else { NIGHT_DRAG_MS };
    min_ms.saturating_sub(elapsed_ms) as u32
}

/// Hotkey modifiers for RegisterHotKey: on/off hotkeys do not repeat while held; brightness hotkeys do.
fn hotkey_mods(index: usize, mods: u32) -> u32 {
    if index == HK_EVENING || index == HK_NIGHT {
        mods | MOD_NOREPEAT
    } else {
        mods
    }
}
const WM_WTSSESSION_CHANGE: u32 = 0x02B1;
const WTS_SESSION_UNLOCK: usize = 0x8;

/// Unlock messages (wtsapi32 loads only in normal mode, test modes do not need it).
fn session_notifications(h: HWND, enable: bool) {
    let f = if enable {
        night_light::function("wtsapi32.dll", c"WTSRegisterSessionNotification")
    } else {
        night_light::function("wtsapi32.dll", c"WTSUnRegisterSessionNotification")
    };
    if f.is_null() {
        return;
    }
    unsafe {
        if enable {
            let f: unsafe extern "system" fn(HWND, u32) -> BOOL = std::mem::transmute(f);
            f(h, 0);
        } else {
            let f: unsafe extern "system" fn(HWND) -> BOOL = std::mem::transmute(f);
            f(h);
        }
    }
}

pub const CLASS: &str = "Dimlark";
const TITLE: &str = "dimlark";
const GLYPH_SUN: &str = "\u{E706}";
const GLYPH_SUN_SMALL: &str = "\u{EC8A}";
const GLYPH_MOON: &str = "\u{E708}";
const GLYPH_GEAR: &str = "\u{E713}";
const GLYPH_ARROW: &str = "\u{E70D}";
/// Night light: half-filled sun from Segoe Fluent Icons (E793). The "BlueLight" icon F08C looks similar, but its
/// first drawing cost 0.5 s of CPU and 4.3 MB of working set, so not that one.
const GLYPH_NIGHT: &str = "\u{E793}";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Scene {
    Panel,
    Settings,
    /// The on-screen indicator (brightness of all monitors).
    Osd,
    /// The indicator after evening dimming was switched on (the longest text).
    OsdEvening,
    /// The indicator after a Night light change (strength, or off).
    OsdNight,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Mode {
    Normal,
    /// Picture of a demo window: own class, made-up monitors (demo.rs), no tray, hotkeys, hook or writes; exits after.
    Snapshot {
        path: PathBuf,
        scene: Scene,
    },
    /// Demo: made-up monitors and Night light, panel always open; no DDC/CI, registry, hotkeys, hook, mutex or files; tray icon only with --tray.
    Demo,
}

/// Only the normal mode reads and writes the real Windows Night light; the demo and snapshot modes get a registry in memory.
fn uses_real_registry(mode: &Mode) -> bool {
    *mode == Mode::Normal
}

/// Only the normal mode has a settings file; the demo and snapshot modes keep settings in memory (they write no files).
fn config_path_for(mode: &Mode, explicit: Option<&Path>) -> Option<PathBuf> {
    if *mode == Mode::Normal {
        config::config_path(explicit)
    } else {
        None
    }
}

pub struct Options {
    pub mode: Mode,
    pub dark: Option<bool>,
    pub scale: Option<f32>,
    /// Demo modes: the made-up Night light is on (--night); the real one is never touched.
    pub night: bool,
    /// `--config <file>`: settings from this file, state.json and log.txt in the same folder.
    pub config: Option<PathBuf>,
    /// `--lang`: window language of the demo modes (overrides config.json).
    pub lang: Option<Lang>,
    /// `--tray`: the demo also shows its tray icon (for measuring).
    pub tray: bool,
    /// `--focus <n>` (snapshots): the n-th place of the keyboard order (from 0) has the focus with its ring shown.
    pub focus: Option<usize>,
}

// --- Colours (translucent layers of the design blended into solid colours) ---

#[derive(Clone, Copy, Debug)]
struct Colors {
    dark: bool,
    surface: u32,
    footer: u32,
    border: u32,
    line: u32,
    text: u32,
    text2: u32,
    text3: u32,
    accent: u32,
    on_accent: u32,
    trace: u32,
    thumb: u32,
    thumb_border: u32,
    off: u32,
    above: u32,
    above_footer: u32,
    key: u32,
    key_border: u32,
    window: u32,
    tab: u32,
    tab_border: u32,
    field: u32,
    field_border: u32,
    field_bottom: u32,
    error: u32,
}

fn night_light(dark: bool) -> Colors {
    let t = draw::Theme::new(dark, highlight_color().map(draw::from_cref));
    if dark {
        Colors {
            dark,
            surface: 0x2C_2C_2C,
            footer: 0x20_20_20,
            border: 0x3D_3D_3D,
            line: 0x3B_3B_3B,
            text: 0xFF_FF_FF,
            text2: 0xD2_D2_D2,
            text3: 0x9F_9F_9F,
            accent: t.highlight,
            on_accent: 0x00_00_00,
            trace: 0x9F_9F_9F,
            thumb: 0x45_45_45,
            thumb_border: 0x56_56_56,
            off: 0xAC_AC_AC,
            above: 0x39_39_39,
            above_footer: 0x2D_2D_2D,
            key: 0x29_29_29,
            key_border: 0x3A_3A_3A,
            window: 0x20_20_20,
            tab: 0x2B_2B_2B,
            tab_border: 0x1D_1D_1D,
            field: 0x37_37_37,
            field_border: 0x3F_3F_3F,
            field_bottom: 0x9E_9E_9E,
            error: 0xFF_99_A4,
        }
    } else {
        Colors {
            dark,
            surface: 0xF9_F9_F9,
            footer: 0xF1_F1_F1,
            border: 0xE0_E0_E0,
            line: 0xE5_E5_E5,
            text: 0x1A_1A_1A,
            text2: 0x62_62_62,
            text3: 0x8A_8A_8A,
            accent: t.highlight,
            on_accent: 0xFF_FF_FF,
            trace: 0x8A_8A_8A,
            thumb: 0xFF_FF_FF,
            thumb_border: 0xDB_DB_DB,
            off: 0x62_62_62,
            above: 0xF0_F0_F0,
            above_footer: 0xE8_E8_E8,
            key: 0xF8_F8_F8,
            key_border: 0xDA_DA_DA,
            window: 0xF3_F3_F3,
            tab: 0xFB_FB_FB,
            tab_border: 0xE5_E5_E5,
            field: 0xFE_FE_FE,
            field_border: 0xE5_E5_E5,
            field_bottom: 0x8A_8A_8A,
            error: 0xC4_2B_1C,
        }
    }
}

struct Fonts {
    t14: Font,
    t14b: Font,
    t12: Font,
    t11: Font,
    h28: Font,
    ik16: Font,
    ik12: Font,
}

impl Fonts {
    fn new(s: f32) -> Fonts {
        let p = |v: f32| (v * s).round() as i32;
        Fonts {
            t14: Font::new(p(14.0), FW_NORMAL),
            // a named instance of the variable font (weight 600), otherwise GDI synthesizes a bolder font
            t14b: Font::with_name("Segoe UI Variable Text Semibold", p(14.0), FW_NORMAL),
            t12: Font::new(p(12.0), FW_NORMAL),
            t11: Font::new(p(11.0), FW_NORMAL),
            h28: Font::with_name("Segoe UI Variable Display Semibold", p(28.0), FW_NORMAL),
            ik16: icon_font(p(16.0), true),
            ik12: icon_font(p(12.0), true),
        }
    }
}

/// Drawing in CSS units (like the design), converted by the scale.
struct K<'a> {
    p: &'a Canvas,
    s: f32,
    f: Colors,
    ps: &'a Fonts,
    /// Scroll offset in CSS units (settings only): content at y is drawn at y - oy.
    oy: f32,
}

impl K<'_> {
    fn o(&self, x: f32, y: f32, w: f32, h: f32) -> Bounds {
        let y = y - self.oy;
        let (x0, y0) = ((x * self.s).round() as i32, (y * self.s).round() as i32);
        let (x1, y1) = (((x + w) * self.s).round() as i32, ((y + h) * self.s).round() as i32);
        Bounds { x: x0, y: y0, w: x1 - x0, h: y1 - y0 }
    }
    fn fill(&self, x: f32, y: f32, w: f32, h: f32, c: u32) {
        self.p.fill(self.o(x, y, w, h), c);
    }
    fn shape(&self, x: f32, y: f32, w: f32, h: f32, r: f32, c: u32) {
        self.p.shape(self.o(x, y, w, h), r * self.s, c);
    }
    fn outline(&self, x: f32, y: f32, w: f32, h: f32, r: f32, c: u32) {
        self.p.shape_outline(self.o(x, y, w, h), r * self.s, self.s.max(1.0).round(), c);
    }
    fn circle(&self, cx: f32, cy: f32, r: f32, c: u32) {
        let (x, y, rr) = (cx * self.s, (cy - self.oy) * self.s, r * self.s);
        self.p.shape(
            Bounds { x: (x - rr).floor() as i32, y: (y - rr).floor() as i32, w: (2.0 * rr).ceil() as i32 + 1, h: (2.0 * rr).ceil() as i32 + 1 },
            rr,
            c,
        );
    }
    #[allow(clippy::too_many_arguments)]
    fn text(&self, font_ref: &Font, c: u32, t: &str, x: f32, y: f32, w: f32, h: f32, dev: u32) {
        self.p.text(font_ref, c, t, self.o(x, y, w, h), dev | DT_SINGLELINE | DT_VCENTER | DT_NOCLIP);
    }
    fn width(&self, font_ref: &Font, t: &str) -> f32 {
        self.p.width(font_ref, t) as f32 / self.s
    }
    #[allow(clippy::too_many_arguments)]
    fn icon(&self, font_ref: &Font, c: u32, g: &str, x: f32, y: f32, w: f32, h: f32) {
        self.text(font_ref, c, g, x, y, w, h, DT_CENTER);
    }
    /// Keyboard focus: a 2 DIP outline (shown only after a key, like Windows).
    fn ring(&self, (x, y, w, h, r): (f32, f32, f32, f32, f32), c: u32) {
        self.p.shape_outline(self.o(x, y, w, h), r * self.s, (2.0 * self.s).round().max(2.0), c);
    }
}

// --- Panel layout (CSS units, width 360) ---

const PW: f32 = 360.0;
const MAIN_X0: f32 = 47.0;
const MAIN_X1: f32 = 313.0;
const MON_X0: f32 = 175.0;
const MON_X1: f32 = 297.0;

fn monitor_y(i: usize) -> f32 {
    122.0 + 52.0 * i as f32
}
fn evening_y(n: usize) -> f32 {
    monitor_y(n) + 12.0 + 1.0 + 12.0 + 4.0
}
/// Night light row (title 20, caption 16, strength slider 20) below the evening.
fn night_y(n: usize) -> f32 {
    evening_y(n) + 36.0 + 12.0
}
fn footer_y(n: usize) -> f32 {
    night_y(n) + 60.0 + 12.0
}
fn panel_height(n: usize) -> f32 {
    footer_y(n) + 49.0
}
/// Strength slider in the panel (0 % left, 100 % right, like the Windows slider) and the middle of its row.
const STRENGTH_X0: f32 = 59.0;
/// Right end aligned with the monitor sliders; the value stands right of it like theirs.
const STRENGTH_X1: f32 = MON_X1;
fn strength_cy(n: usize) -> f32 {
    night_y(n) + 50.0
}
/// The caption with the strength and the slider: redrawn together while dragging.
fn strength_band(n: usize) -> (f32, f32) {
    (night_y(n) + 18.0, strength_cy(n) + 14.0)
}
/// What the wheel over the panel changes: a monitor row that monitor, the strength band the Night light strength,
/// the evening, Night light title and footer rows nothing, everything above the evening row all monitors.
fn wheel_target(n: usize, x: f32, y: f32, night_error: bool) -> Option<Element> {
    if x < 0.0 {
        return None;
    }
    if let Some(i) = (0..n).find(|&i| (monitor_y(i)..monitor_y(i) + 52.0).contains(&y)) {
        return Some(Element::Mon(i));
    }
    if y < evening_y(n) - 4.0 {
        return Some(Element::Main);
    }
    let (b0, b1) = strength_band(n);
    if !night_error && (b0..b1).contains(&y) {
        return Some(Element::Strength);
    }
    None
}
/// Strength 0 to 100 % from a position on a slider.
fn strength_from_x(x: f32, x0: f32, x1: f32) -> u8 {
    (((x - x0) / (x1 - x0)).clamp(0.0, 1.0) * 100.0).round() as u8
}
/// Keyboard order of the panel: the main slider, each monitor with a slider, evening, Night light, its strength and the
/// gear. A monitor without a value and the strength while Night light cannot be controlled are skipped.
fn panel_focus_order(main_ok: bool, mon_ok: &[bool], night_error: bool) -> Vec<Element> {
    let mut v = Vec::new();
    if main_ok {
        v.push(Element::Main);
    }
    v.extend(mon_ok.iter().enumerate().filter(|(_, ok)| **ok).map(|(i, _)| Element::Mon(i)));
    v.extend([Element::Evening, Element::Night]);
    if !night_error {
        v.push(Element::Strength);
    }
    v.push(Element::Gear);
    v
}

/// Tab (forward) or Shift+Tab (back) in `order`, wrapping around; from nothing the first or the last.
fn next_focus<E: Copy + PartialEq>(order: &[E], cur: Option<E>, back: bool) -> Option<E> {
    let n = order.len();
    if n == 0 {
        return None;
    }
    let i = match cur.and_then(|c| order.iter().position(|&x| x == c)) {
        None if back => n - 1,
        None => 0,
        Some(i) if back => (i + n - 1) % n,
        Some(i) => (i + 1) % n,
    };
    Some(order[i])
}

/// A key on a focused slider of 0 to 100: arrows `small`, Page Up and Down `big` (up is more, as in Windows 11),
/// Home 0 and End 100. None = not a slider key.
fn slider_key(vk: usize, cur: i32, small: i32, big: i32) -> Option<i32> {
    let v = match vk {
        VK_LEFT | VK_DOWN => cur - small,
        VK_RIGHT | VK_UP => cur + small,
        VK_PRIOR => cur + big,
        VK_NEXT => cur - big,
        VK_HOME => 0,
        VK_END => 100,
        _ => return None,
    };
    Some(v.clamp(0, 100))
}

/// Focus ring of a panel element: (x, y, w, h, radius), inside the band that is redrawn for that element.
fn panel_ring(n: usize, e: Element) -> (f32, f32, f32, f32, f32) {
    let slider = |x0: f32, x1: f32, cy: f32| (x0 - 14.0, cy - 13.0, x1 - x0 + 28.0, 26.0, 13.0);
    match e {
        Element::Main => slider(MAIN_X0, MAIN_X1, 61.0),
        Element::Mon(i) => slider(MON_X0, MON_X1, monitor_y(i) + 26.0),
        Element::Strength => slider(STRENGTH_X0, STRENGTH_X1, strength_cy(n)),
        Element::Evening => (5.0, evening_y(n) - 4.0, PW - 10.0, 44.0, 4.0),
        // the whole row with its strength slider (like the hover), so the line never crosses the thumb
        Element::Night => (5.0, night_y(n) - 4.0, PW - 10.0, 68.0, 4.0),
        Element::Gear => (315.0, footer_y(n) + 9.0, 36.0, 32.0, 4.0),
    }
}

/// Settings rows: Tab and Shift+Tab go through all of them in order; the window scrolls so the focused row is whole.
fn settings_scroll_to(oy: f32, row_y: f32, view_h: f32) -> f32 {
    let v = if row_y - 8.0 < oy {
        row_y - 8.0
    } else if row_y + 52.0 + 8.0 > oy + view_h {
        row_y + 52.0 + 8.0 - view_h
    } else {
        oy
    };
    settings_scroll_clamp(v, view_h)
}

/// Band of the main slider and the percentage in the heading (changes with every brightness change, because it is an average).
const MAIN_BAND: (f32, f32) = (15.0, 83.0);
/// Band of a monitor row.
fn monitor_band(i: usize) -> (f32, f32) {
    (monitor_y(i), monitor_y(i) + 52.0)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Element {
    Main,
    Mon(usize),
    Evening,
    /// Night light row (a click toggles Windows Night light; when it cannot be controlled, opens its Windows settings).
    Night,
    /// Night light strength slider.
    Strength,
    Gear,
}

// --- Settings layout (CSS units) ---

const SETTINGS_W: f32 = 680.0;
const SETTINGS_H: f32 = 946.0;

/// Scroll offset of the settings kept within the content (0 when the whole height fits).
fn settings_scroll_clamp(v: f32, view_h: f32) -> f32 {
    v.clamp(0.0, (SETTINGS_H - view_h).max(0.0))
}

/// The scroll bar of the settings: (top in the window, height), None when everything fits.
fn scroll_thumb(oy: f32, view_h: f32) -> Option<(f32, f32)> {
    if view_h >= SETTINGS_H || view_h <= 0.0 {
        return None;
    }
    let track = view_h - 8.0;
    let h = (track * view_h / SETTINGS_H).max(24.0);
    let max = SETTINGS_H - view_h;
    Some((4.0 + (track - h) * (oy / max).clamp(0.0, 1.0), h))
}

/// Client height of the settings window in pixels: the whole settings, or less when the work area is lower
/// (`frame` = the window height minus its client height, all in pixels).
fn settings_client_px(s: f32, work_h: i32, frame: i32) -> i32 {
    ((SETTINGS_H * s).round() as i32).min(work_h - frame).max((200.0 * s).round() as i32)
}

/// Settings window system keys (Alt combinations): taken only while a shortcut is being recorded, together with the
/// WM_SYSCHAR and WM_SYSKEYUP of that press; otherwise Windows gets them (Alt+F4 closes, Alt+Space opens the window menu).
fn settings_sys_key(msg: u32, recording: bool, taken_before: bool) -> bool {
    if msg == WM_SYSKEYDOWN {
        recording
    } else {
        taken_before
    }
}

/// Width of the indicator in CSS units: the brightness bar 220, the text ones wider so the longest Slovak text fits
/// (the Slovak "evening dimming on" is about 173 wide in Segoe UI Variable 14, the text box is 200).
fn osd_width(kind: Osd) -> f32 {
    match kind {
        Osd::Evening(_) | Osd::Night(None) | Osd::NightFailed => 264.0,
        // the strength has a bar like the brightness
        Osd::All | Osd::One(_) | Osd::Night(Some(_)) => 220.0,
    }
}

/// Left edge of the icon of a text indicator of width `w`: icon (20), gap (12) and the text centred together, never
/// closer than 16 to the edge.
fn osd_text_x(w: f32, text_w: f32) -> f32 {
    ((w - 20.0 - 12.0 - text_w) / 2.0).max(16.0)
}

/// Settings tabs in order from the top.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tab {
    /// Hotkey (index into config::hotkeys; HK_ONE_UP is the pair brighter and darker).
    Sk(usize),
    Wheel,
    Evening,
    From,
    Morning,
    DayLevel,
    /// Windows Night light schedule (read only) and the button to its Windows settings.
    NightSchedule,
    NightStrength,
    Startup,
    Language,
}

/// Tabs and their top edge (52 + 2 each; groups Keyboard shortcuts, Evening, Startup).
const TABS: [(Tab, f32); 14] = [
    (Tab::Sk(HK_ALL_UP), 86.0),
    (Tab::Sk(HK_ALL_DOWN), 140.0),
    (Tab::Sk(HK_ONE_UP), 194.0),
    (Tab::Sk(HK_EVENING), 248.0),
    (Tab::Sk(HK_NIGHT), 302.0),
    (Tab::Wheel, 356.0),
    (Tab::Evening, 452.0),
    (Tab::From, 506.0),
    (Tab::Morning, 560.0),
    (Tab::DayLevel, 614.0),
    (Tab::NightSchedule, 668.0),
    (Tab::NightStrength, 722.0),
    (Tab::Startup, 818.0),
    (Tab::Language, 872.0),
];
/// Group headings: Keyboard shortcuts, Evening, Startup.
const Y_HEADINGS: [f32; 3] = [60.0, 426.0, 792.0];

#[cfg(test)]
fn tab_y(k: Tab) -> f32 {
    TABS.iter().find(|p| p.0 == k).map(|p| p.1).unwrap_or(0.0)
}
/// Morning (day) level tab: a field per monitor (width, gap).
const FIELD_DAY: (f32, f32) = (124.0, 8.0);

/// Left edge of the day level field of monitor `j` of `n` (aligned right to `r`).
fn day_field_x(r: f32, n: usize, j: usize) -> f32 {
    r - (n - j) as f32 * FIELD_DAY.0 - (n - 1 - j) as f32 * FIELD_DAY.1
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Choice {
    Step,
    From,
    Morning,
    /// Day (morning) level of the monitor with the index.
    DayLevel(usize),
    Language,
}

/// Values of `language` in the order of the language menu.
const LANGUAGES: [&str; 3] = ["auto", "en", "sk"];
/// Width of the language field in the settings.
const LANGUAGE_W: f32 = 264.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Osd {
    All,
    One(usize),
    Evening(bool),
    /// Night light: strength, or off.
    Night(Option<u8>),
    /// Night light could not be switched or changed.
    NightFailed,
}

enum Effect {
    ShowPanel,
    HidePanel,
    Osd,
    Config,
    TrayMenu,
    Menu(Choice, i32, i32),
    End,
    MoveSettings(RECT),
    Snapshot,
    /// SetCapture and ReleaseCapture send WM_CAPTURECHANGED synchronously: only outside the borrowed App.
    Capture(HWND),
    Release,
    HideOsd,
    /// Window frame by theme (DwmSetWindowAttribute may send messages synchronously).
    Frame(HWND, bool, u32),
    /// Windows Settings, Night light page (ShellExecuteW, outside the borrowed App).
    OpenNightSettings,
}

struct Monitor {
    info: MonitorInfo,
    name: String,
    /// Requested (shown) brightness.
    brightness: Option<i32>,
    error: Option<u32>,
    reply: Replies,
    worker: Option<Worker>,
    /// Last brightness confirmed by the monitor (successful write or read).
    confirmed: Option<i32>,
    /// The last write failed: the same value is sent again, a difference on read is not a manual change.
    write_failed: bool,
    retries: u8,
    /// Highest order of a read error (reply to a fresh read request).
    read_error_pct: u64,
}

impl Monitor {
    fn new(info: MonitorInfo, name: String, worker: Option<Worker>) -> Monitor {
        // the thread could not start: an error right away, so that the evening does not wait forever
        let error = worker.is_none().then_some(1);
        Monitor { info, name, brightness: None, error, reply: Replies::default(), worker, confirmed: None, write_failed: false, retries: 0, read_error_pct: 0 }
    }
}

/// Messages that arrived while App was borrowed and were rejected by try_borrow_mut (they went to DefWindowProc).
static REJECTED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
/// Numbers of rejected messages (at most 8, printed in test mode).
static REJECTED_MESSAGES: Mutex<Vec<u32>> = Mutex::new(Vec::new());

// Mouse hook: only a comparison with the icon rectangle and PostMessage (the mouse must not slow down).
static HOOK_WINDOW: AtomicIsize = AtomicIsize::new(0);
static HOOK_L: AtomicI32 = AtomicI32::new(0);
static HOOK_T: AtomicI32 = AtomicI32::new(0);
static HOOK_R: AtomicI32 = AtomicI32::new(0);
static HOOK_B: AtomicI32 = AtomicI32::new(0);
static HAK_PREC: AtomicBool = AtomicBool::new(false);
/// Time of the last event in the hook (GetTickCount64): a hook that Windows silently removed reports nothing.
static HOOK_EVENT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

unsafe extern "system" fn mouse_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == 0 && lp != 0 {
        let m = &*(lp as *const MSLLHOOKSTRUCT);
        HOOK_EVENT.store(GetTickCount64(), Ordering::Relaxed);
        let inside_hook = m.pt.x >= HOOK_L.load(Ordering::Relaxed)
            && m.pt.x < HOOK_R.load(Ordering::Relaxed)
            && m.pt.y >= HOOK_T.load(Ordering::Relaxed)
            && m.pt.y < HOOK_B.load(Ordering::Relaxed);
        let s = wp as u32;
        if inside_hook && (s == WM_MOUSEWHEEL || s == WM_MOUSEHWHEEL) {
            PostMessageW(HOOK_WINDOW.load(Ordering::Relaxed), WM_DIM_WHEEL, wp, (m.mouseData >> 16) as i16 as isize);
        } else if !inside_hook && s == WM_MOUSEMOVE && !HAK_PREC.swap(true, Ordering::Relaxed) {
            PostMessageW(HOOK_WINDOW.load(Ordering::Relaxed), WM_DIM_HOOK_GONE, 0, 0);
        }
    }
    CallNextHookEx(0, code, wp, lp)
}

fn now_ms() -> u64 {
    unsafe { GetTickCount64() }
}

/// Local time in seconds since 1. 1. 1970 (for the evening plan).
fn local_time_s() -> i64 {
    if let Some(t) = demo::fixed_clock_s() {
        return t;
    }
    let mut st = SYSTEMTIME::default();
    unsafe { GetLocalTime(&mut st) };
    day_from_date(st.wYear as i32, st.wMonth as u32, st.wDay as u32) * 86_400 + st.wHour as i64 * 3600 + st.wMinute as i64 * 60 + st.wSecond as i64
}

struct App {
    mode: Mode,
    lang: Lang,
    demo_tray: bool,
    main_part: HWND,
    panel: HWND,
    osd: HWND,
    settings_window: HWND,
    dark_choice: Option<bool>,
    f: Colors,
    forced_scale: Option<f32>,
    panel_scale: f32,
    osd_scale: f32,
    fonts: Vec<(i32, Fonts)>,
    canvas: [Option<Canvas>; 3],
    settings: Config,
    config_path: Option<PathBuf>,
    state_path: Option<PathBuf>,
    state: EveningState,
    monitors: Vec<Monitor>,
    generation: u32,
    order: u64,
    all_slider: AllSlider,
    all_idx: Vec<usize>,
    dragging: Option<Element>,
    dragged: i32,
    hover: Option<Element>,
    tracking_leave: bool,
    tray_icon: HICON,
    window_icon: (HICON, HICON),
    tray: bool,
    msg_tray: u32,
    hook: HHOOK,
    hook_permanent: bool,
    saw_motion: bool,
    hotkeys_ok: [bool; HOTKEY_COUNT],
    recording: Option<usize>,
    settings_hover: Option<usize>,
    /// Scroll offset of the settings in CSS units (a window lower than the settings).
    settings_scroll: f32,
    /// The last Alt key press went to the shortcut being recorded (its WM_SYSCHAR and WM_SYSKEYUP too).
    sys_taken: bool,
    drag_to: bool,
    startup_error: Option<String>,
    /// The last failed write of config.json or state.json, shown in the settings window until a write succeeds.
    save_error: std::cell::RefCell<Option<String>>,
    /// A click on the icon toggles the panel; 300 ms guard after closing by focus loss.
    switch: PanelToggle,
    /// The panel is shown (set before ShowWindow, so that a focus loss during its own hiding writes nothing).
    panel_shown: bool,
    morning_from: Option<Vec<i32>>,
    interval: u32,
    osd_kind: Osd,
    wheel: Wheel,
    menu: Vec<i32>,
    snapshot_done: bool,
    closing: bool,
    /// When monitors were last loaded (start, wake-up, change): a DDC error counts as known only after 25 s.
    loaded_ms: u64,
    /// Last read request for all monitors: (first order, time).
    read_request: Option<(u64, u64)>,
    /// Static layer of the panel (everything except sliders and percentages) and the key of its content.
    static_layer: Option<(String, Canvas)>,
    /// When the tip and the icon rectangle were last refreshed (at most once per 500 ms).
    tip_ms: u64,
    /// Dragging: when the band was last invalidated and the band deferred to the T_DRAW timer.
    drawn_ms: u64,
    pending_band: Option<(f32, f32)>,
    /// Windows Night light (normal mode the registry, test modes a registry in memory).
    night: NightLight,
    /// What the registry said last (read on start, on open, after every change of the keys and every write).
    night_status: Result<NightStatus, NightError>,
    /// The last switch or strength change failed (shown until the next one succeeds or the panel opens again).
    night_failed: bool,
    /// Strength under the dragged slider (shown before it is written).
    night_shown: Option<u8>,
    /// Strength waiting to be written (coalesced by T_NIGHT) and the time of the last write.
    night_pending: Option<u8>,
    night_write_ms: u64,
    /// Field 70 (live preview) is currently on in the registry and T_NIGHT_CLEAR will turn it off after the drag.
    night_preview_active: bool,
    /// Failed preview clears in a row (retry_preview_clear).
    night_clear_tries: u8,
    /// A finished drag deferred its final write to T_NIGHT; log it and show the OSD once it writes.
    night_finish_pending: bool,
    night_osd_on_write: bool,
    /// Dragging the strength slider in the settings.
    strength_dragging: bool,
    /// Keyboard focus in the panel and whether its ring shows (only after a key, never after a click).
    focus: Option<Element>,
    focus_ring: bool,
    /// Keyboard focus in the settings (index into TABS), its ring, and the monitor field of the morning row.
    settings_focus: Option<usize>,
    settings_ring: bool,
    settings_day: usize,
    /// A switch knob sliding: which, since when (ms) and towards on or off.
    slide: Option<(Slide, u64, bool)>,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| a.try_borrow_mut().ok().and_then(|mut g| g.as_mut().map(f)))
}

impl App {
    fn is_normal(&self) -> bool {
        self.mode == Mode::Normal
    }

    fn fonts(&mut self, s: f32) -> usize {
        let k = (s * 100.0).round() as i32;
        if let Some(i) = self.fonts.iter().position(|(m, _)| *m == k) {
            return i;
        }
        if self.fonts.len() > 2 {
            self.fonts.remove(0);
        }
        self.fonts.push((k, Fonts::new(s)));
        self.fonts.len() - 1
    }

    // --- monitors and brightness ---

    /// Detects monitors again (start, monitor change, wake-up). Old threads stop and new ones wait for them
    /// to end (outside the UI thread), so that two threads never talk to one monitor. The caller releases the mouse capture.
    fn load_monitors(&mut self) {
        let old_values: Vec<_> = self
            .monitors
            .iter()
            .filter_map(|m| m.worker.as_ref())
            .map(|w| {
                w.stop();
                w.shared()
            })
            .collect();
        // the index of the dragged monitor may point to another monitor after the change
        let dragged_strength = self.dragging == Some(Element::Strength);
        self.dragging = None;
        self.generation = self.generation.wrapping_add(1) & 0xFFFF;
        let infos = if self.is_normal() { monitors::detect() } else { demo::monitors(demo::get()) };
        let names = monitors::name_by_layout(&infos.iter().map(|m| m.layout).collect::<Vec<_>>());
        let send = monitors::to_window(self.main_part);
        self.monitors = infos
            .into_iter()
            .zip(names)
            .take(255)
            .enumerate()
            .map(|(i, (info, name))| {
                let worker = Worker::start(&info, send.clone(), monitors::key(self.generation, i), old_values.clone());
                Monitor::new(info, name, worker)
            })
            .collect();
        self.loaded_ms = now_ms();
        self.apply_morning_levels();
        self.read_all();
        self.rebuild_all_slider();
        if dragged_strength {
            // strength drag interrupted: the last value is written as on release
            self.end_strength_drag(false);
        }
        self.redraw_panel();
    }

    fn read_all(&mut self) {
        self.read_request = Some((self.order + 1, now_ms()));
        for m in &mut self.monitors {
            self.order += 1;
            if let Some(w) = &m.worker {
                w.read(self.order);
            }
        }
    }

    /// Fresh read before the evening or the morning return starts: true = the replies are there, start.
    fn fresh(&mut self) -> bool {
        let reply: Vec<u64> = self.monitors.iter().map(|m| m.reply.last_read.max(m.read_error_pct)).collect();
        match fresh_read(self.read_request, &reply, now_ms()) {
            Freshness::Done => true,
            Freshness::Wait => false,
            Freshness::Request => {
                self.read_all();
                false
            }
        }
    }

    /// Asks the monitor thread for a write; returns whether the write was sent. Redraws only the monitor row and the main slider.
    fn set(&mut self, i: usize, v: i32) -> bool {
        let v = clamp(v);
        let Some(m) = self.monitors.get_mut(i) else { return false };
        if !needs_write(m.brightness, v, m.write_failed) {
            return false;
        }
        m.brightness = Some(v);
        self.order += 1;
        m.reply.write_request(self.order);
        if let Some(w) = &m.worker {
            w.write(self.order, v);
        }
        self.redraw_band(MAIN_BAND);
        self.redraw_band(monitor_band(i));
        true
    }

    fn rebuild_all_slider(&mut self) {
        self.all_idx = (0..self.monitors.len()).filter(|&i| self.monitors[i].brightness.is_some()).collect();
        let h: Vec<i32> = self.all_idx.iter().map(|&i| self.monitors[i].brightness.unwrap_or(MIN)).collect();
        self.all_slider = AllSlider::new(&h);
    }

    fn apply_all_slider(&mut self, h: Vec<i32>) {
        let idx = self.all_idx.clone();
        for (k, i) in idx.into_iter().enumerate() {
            if let Some(&v) = h.get(k) {
                self.set(i, v);
            }
        }
    }

    fn main_value(&self) -> Option<i32> {
        if self.dragging == Some(Element::Main) {
            return Some(self.dragged);
        }
        let h: Vec<i32> = self.monitors.iter().filter_map(|m| m.brightness).collect();
        (!h.is_empty()).then(|| average(&h))
    }

    /// A manual change during the evening: no brightness change until morning, in the morning the pre-evening brightness comes back.
    /// During the morning return it ends the return (further steps would overwrite the user's choice).
    fn manual_change(&mut self) {
        if logic::manual_change(&mut self.state, self.morning_from.is_some()) {
            logfile::write(&format!("manual change during the evening or the return, morning to {}", self.day_levels_text()));
            self.morning_from = None;
            self.save_state();
        }
    }

    fn step_all(&mut self, d: i32) {
        if self.all_idx.len() != self.monitors.iter().filter(|m| m.brightness.is_some()).count() {
            self.rebuild_all_slider();
        }
        let h = self.all_slider.step(d);
        self.apply_all_slider(h);
        self.manual_change();
    }

    fn step_one(&mut self, i: usize, d: i32) {
        if let Some(v) = self.monitors.get(i).and_then(|m| m.brightness) {
            self.set(i, v + d);
            self.rebuild_all_slider();
            self.manual_change();
        }
    }

    fn monitor_under_mouse(&self) -> Option<usize> {
        let mut p = POINT::default();
        unsafe { GetCursorPos(&mut p) };
        let h = unsafe { MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST) };
        self.monitors.iter().position(|m| m.info.hmon == h)
    }

    fn on_reply(&mut self, msg: u32, wp: WPARAM, lp: LPARAM) {
        let (gen, i, kind) = monitors::unpack_key(wp);
        let (p, v) = monitors::unpack(lp);
        if gen != self.generation || i >= self.monitors.len() {
            return;
        }
        // the reply carries the low 32 bits of the order
        let p = expand_order(self.order, p);
        match msg {
            WM_DIM_READ => {
                let m = &mut self.monitors[i];
                // an older read or a read from before a write is dropped
                if !m.reply.accept_read(p) {
                    return;
                }
                let v = v as i32;
                let external = is_external_change(m.confirmed, v, m.write_failed);
                // a 1 % difference at the confirmed value is rounding of the monitor range: the value stays
                let rounding = !m.write_failed && m.confirmed.is_some_and(|q| (q - v).abs() <= 1);
                m.confirmed = Some(v);
                let had_error = m.error.take().is_some();
                let new = if rounding { m.brightness.or(Some(v)) } else { Some(v) };
                if m.brightness != new {
                    m.brightness = new;
                    if self.dragging.is_none() {
                        self.rebuild_all_slider();
                    }
                    if external {
                        // another program (for example another brightness tool) changed the brightness: during the evening it counts as a manual change
                        self.manual_change();
                    }
                    self.redraw_panel();
                    if self.morning_from.is_none() {
                        self.tick();
                    }
                } else if had_error {
                    self.redraw_panel();
                }
            }
            WM_DIM_WRITTEN => {
                let m = &mut self.monitors[i];
                // the monitor has this value (writes go in order)
                m.confirmed = Some(v as i32);
                if m.reply.write_is_latest(p) {
                    m.write_failed = false;
                    m.retries = 0;
                    if m.error.take().is_some() {
                        self.redraw_panel();
                    }
                }
            }
            WM_DIM_ERROR => {
                let m = &mut self.monitors[i];
                match kind {
                    monitors::KIND_WRITE => {
                        if !m.reply.write_is_latest(p) {
                            return;
                        }
                        m.error = Some(v);
                        m.write_failed = true;
                        // retry after 2 s, at most 3 times (then on the next plan step or manual change)
                        if m.retries < 3 {
                            unsafe { SetTimer(self.main_part, T_RETRY, 2000, null()) };
                        }
                    }
                    monitors::KIND_READ => {
                        m.error = Some(v);
                        m.read_error_pct = m.read_error_pct.max(p);
                    }
                    _ => m.error = Some(v),
                }
                self.redraw_panel();
            }
            _ => {}
        }
    }

    /// Retries failed writes (timer 2 s after an error, at most 3 times).
    fn retry_writes(&mut self) {
        for i in 0..self.monitors.len() {
            let m = &mut self.monitors[i];
            if m.write_failed && m.retries < 3 {
                m.retries += 1;
                if let Some(v) = m.brightness {
                    self.set(i, v);
                }
            }
        }
    }

    // --- evening ---

    fn evening_allowed(&self) -> bool {
        self.is_normal()
    }

    fn before_for_monitors(&self) -> Vec<(usize, i32)> {
        self.monitors.iter().enumerate().filter_map(|(i, m)| self.state.before_evening.iter().find(|(id, _)| *id == m.info.id).map(|(_, v)| (i, *v))).collect()
    }

    /// Monitors and their morning target (day level, otherwise the pre-evening brightness).
    fn morning_for_monitors(&self) -> Vec<(usize, i32)> {
        self.monitors.iter().enumerate().filter_map(|(i, m)| morning_target(&self.state, &m.info.id).map(|v| (i, v))).collect()
    }

    /// "Left 57%, Top 66%, Main 76%" (morning target) for the log.
    /// Monitor identity for config.json: (EDID model, position by layout) in the order of the list.
    fn monitor_identity(&self) -> Vec<(String, String)> {
        let pos = monitors::positions_by_layout(&self.monitors.iter().map(|m| m.info.layout).collect::<Vec<_>>());
        self.monitors.iter().zip(pos).map(|(m, p)| (m.info.model.clone(), p)).collect()
    }

    /// Morning levels from config.json become the day levels of the monitors found (normal mode only).
    fn apply_morning_levels(&mut self) {
        if !self.is_normal() || self.settings.morning_levels.is_empty() {
            return;
        }
        let ids: Vec<String> = self.monitors.iter().map(|m| m.info.id.clone()).collect();
        let p = config::morning_percents(&self.settings.morning_levels, &self.monitor_identity());
        let mut change = false;
        for (id, v) in ids.iter().zip(p) {
            if let Some(v) = v {
                if self.state.day_levels.iter().find(|(i, _)| i == id).map(|p| p.1) != Some(v) {
                    set_day_level(&mut self.state, id, v);
                    change = true;
                }
            }
        }
        if change {
            logfile::write(&format!("day levels from config.json: {}", self.day_levels_text()));
            self.save_state();
        }
    }

    fn day_levels_text(&self) -> String {
        let c: Vec<String> = self
            .monitors
            .iter()
            .map(|m| format!("{} {}", m.name, morning_target(&self.state, &m.info.id).map(|v| format!("{v}%")).unwrap_or_else(|| "?".into())))
            .collect();
        c.join(", ")
    }

    fn values_known(&self) -> bool {
        let st: Vec<(bool, bool)> = self.monitors.iter().map(|m| (m.brightness.is_some(), m.error.is_some())).collect();
        logic::values_known(&st, now_ms().saturating_sub(self.loaded_ms))
    }

    fn evening_apply(&mut self, fraction: f32) {
        let par = self.before_for_monitors();
        if par.is_empty() {
            return;
        }
        let before_evening: Vec<i32> = par.iter().map(|p| p.1).collect();
        let target = evening_values(&before_evening, self.settings.evening.target, fraction);
        let mut change = false;
        for ((i, _), v) in par.iter().zip(target) {
            change |= self.set(*i, v);
        }
        if change {
            self.rebuild_all_slider();
        }
    }

    /// Evening plan: called by a timer (30 s, 1 s during a fade), after start, wake-up and a settings change.
    fn tick(&mut self) {
        if !self.evening_allowed() {
            return;
        }
        if !self.tray {
            self.add_tray_icon();
        }
        let t = local_time_s();
        let mut fast = false;
        let mut return_done = false;
        match plan(t, &self.settings.evening, &self.state) {
            Step::Manual => self.morning_from = None,
            Step::Nothing => {
                self.morning_from = None;
                // during the day: a monitor without a day level gets it from the read value (the morning returns to it)
                if self.values_known() {
                    let h: Vec<(String, i32)> = self.monitors.iter().filter_map(|m| m.brightness.map(|v| (m.info.id.clone(), v))).collect();
                    if fill_day_levels(&mut self.state, t, &self.settings.evening, &h) {
                        logfile::write(&format!("day levels filled in: {}", self.day_levels_text()));
                        self.save_state();
                        self.redraw_settings();
                    }
                }
            }
            Step::Start { day, fraction } => {
                // pre-evening brightness from a fresh read (meanwhile another program or the monitor buttons may have changed it)
                if self.values_known() && self.fresh() {
                    self.state.day = Some(day);
                    self.state.manual = false;
                    self.state.before_evening = self.monitors.iter().filter_map(|m| m.brightness.map(|v| (m.info.id.clone(), v))).collect();
                    logfile::write(&format!(
                        "evening starts (fraction {fraction:.2}), target {}%, morning to {}",
                        self.settings.evening.target,
                        self.day_levels_text()
                    ));
                    self.save_state();
                    self.evening_apply(fraction);
                    fast = fraction < 1.0;
                } else {
                    fast = true;
                }
            }
            Step::Carry { day } => {
                // PC turned on only during the next evening: continue with the brightness from before the previous evening, evening brightness right away
                self.state.day = Some(day);
                self.state.manual = false;
                self.morning_from = None;
                self.save_state();
                if self.values_known() {
                    self.evening_apply(1.0);
                }
                fast = !self.values_known();
            }
            Step::Hold { fraction } => {
                if self.values_known() {
                    self.evening_apply(fraction);
                }
                fast = fraction < 1.0 || !self.values_known();
                // during a fade read every 30 s: a change from another program then counts as manual
                if fraction < 1.0 && self.read_request.is_none_or(|(_, t0)| now_ms().saturating_sub(t0) >= 30_000) {
                    self.read_all();
                }
            }
            Step::Restore { fraction } if fraction < 1.0 && self.morning_from.is_none() && !self.fresh() => {
                // the morning return starts from the real brightness (fresh read, at most 5 s)
                fast = true;
            }
            Step::Restore { fraction } => {
                // in the morning to the day level (settings), otherwise to the pre-evening brightness
                let par = self.morning_for_monitors();
                if self.morning_from.as_ref().is_none_or(|o| o.len() != par.len()) {
                    self.morning_from = Some(par.iter().map(|&(i, v)| self.monitors[i].brightness.unwrap_or(v)).collect());
                    logfile::write(&format!("morning return in {} s to {}", MORNING_S, self.day_levels_text()));
                }
                let from = self.morning_from.clone().unwrap_or_default();
                let before_evening: Vec<i32> = par.iter().map(|p| p.1).collect();
                let target = between(&from, &before_evening, fraction);
                for ((i, _), v) in par.iter().zip(target) {
                    self.set(*i, v);
                }
                if fraction >= 1.0 {
                    let day = self.state.day.take();
                    self.state.done_days = day;
                    self.state.manual = false;
                    self.state.before_evening.clear();
                    self.morning_from = None;
                    self.save_state();
                    self.rebuild_all_slider();
                    return_done = true;
                } else {
                    fast = true;
                }
            }
        }
        let ms = if fast { 1000 } else { 30_000 };
        if ms != self.interval {
            unsafe { SetTimer(self.main_part, T_PLAN, ms, null()) };
            self.interval = ms;
        }
        // after the return the next step right away (for example the start of the evening), not in 30 s; day is empty already, Restore is not repeated
        if return_done {
            self.tick();
        }
    }

    fn toggle_evening(&mut self) {
        self.settings.evening.enabled = !self.settings.evening.enabled;
        self.start_slide(Slide::Evening, self.settings.evening.enabled);
        if self.settings.evening.enabled {
            self.state.done_days = None;
            self.state.skip_tonight = None;
            self.save_state();
        }
        self.save_config();
        self.tick();
        self.redraw_panel();
        self.redraw_settings();
    }

    fn evening_label(&self) -> String {
        let v = &self.settings.evening;
        let t = local_time_s();
        if self.is_normal() && v.enabled && self.state.day.is_none() && self.state.skip_tonight.is_some() && self.state.skip_tonight == evening_at(t, v) {
            return self.tf(T::EveningSkipped, &[&time_text(v.from_min)]);
        }
        self.evening_label_text(false)
    }

    /// When the evening starts and when the morning returns; `short` for a narrow font (without "from"). The morning
    /// levels per monitor are in the settings ("Morning brightness"): a row of numbers without names says little here.
    fn evening_label_text(&self, short: bool) -> String {
        let v = &self.settings.evening;
        let mut morning = i18n::morning_text(self.lang, v.morning_min, &[]);
        if short {
            morning = i18n::morning_short(self.lang, &morning);
        }
        if v.enabled && self.state.day.is_some() {
            return self.tf(T::EveningNow, &[&morning]);
        }
        self.tf(if short { T::EveningPlanShort } else { T::EveningPlan }, &[&time_text(v.from_min), &self.pct(v.target), &morning])
    }

    // --- night light (Windows Night light, night_light.rs) ---

    /// Reads Windows Night light again (start, open of the panel or settings, a change of its registry keys, unlock) and
    /// redraws what changed. `clear_failure`: a new look (open), a failed change is not shown any more.
    fn refresh_night(&mut self, clear_failure: bool) {
        let s = self.night.status();
        if let Err(e) = &s {
            if self.night_status.as_ref().err() != Some(e) {
                logfile::write(&e.text());
            }
        }
        let failed = self.night_failed && !clear_failure;
        if s != self.night_status || failed != self.night_failed {
            self.night_status = s;
            self.night_failed = failed;
            self.redraw_panel();
            self.redraw_settings();
        }
    }

    fn night_on(&self) -> bool {
        self.night_status.as_ref().is_ok_and(|s| s.on)
    }

    /// Windows Night light cannot be read or the last change failed: the row offers its Windows settings instead.
    fn night_error(&self) -> bool {
        self.night_failed || self.night_status.is_err()
    }

    /// Strength shown: the dragged value, a pending deferred write, otherwise the one in the registry.
    fn night_strength(&self) -> Option<u8> {
        self.night_shown.or(self.night_pending).or_else(|| self.night_status.as_ref().ok().map(|s| s.strength))
    }

    /// Result of a switch or strength change: kept, an error goes to the log (and the caller shows it on the OSD).
    fn night_done(&mut self, r: Result<NightStatus, NightError>, what: &str) -> bool {
        let ok = r.is_ok();
        match r {
            Ok(s) => {
                logfile::write(&format!("Windows Night light {what}: {}, strength {} % ({} K)", if s.on { "on" } else { "off" }, s.strength, s.kelvin));
                self.night_status = Ok(s);
            }
            Err(e) => {
                logfile::write(&format!("Windows Night light {what} failed: {}", e.text()));
                // what the registry says now (the value may be fine, the change was not)
                self.night_status = self.night.status();
            }
        }
        self.night_failed = !ok;
        self.redraw_panel();
        self.redraw_settings();
        ok
    }

    /// Switch in the panel or a hotkey: the opposite of what the registry says right now. The OSD shows the result.
    fn toggle_night(&mut self, source: &str) {
        // a strength still waiting for its write is stored first (no preview pulse: the switch applies it), never dropped:
        // when that fails, nothing is switched, the value stays waiting (T_NIGHT tries it again) and the OSD says so
        if let Some(v) = self.night_pending {
            unsafe { KillTimer(self.main_part, T_NIGHT) };
            self.night_write_ms = now_ms();
            if let Err(e) = self.night.store_strength(v) {
                logfile::write(&format!("Windows Night light strength {v} % before the switch failed, not switched: {}", e.text()));
                unsafe { SetTimer(self.main_part, T_NIGHT, NIGHT_SLOW_MS as u32, null()) };
                self.night_status = self.night.status();
                self.night_failed = true;
                self.osd_kind = Osd::NightFailed;
                self.redraw_panel();
                self.redraw_settings();
                return;
            }
            self.night_pending = None;
        }
        self.night_finish_pending = false;
        self.night_osd_on_write = false;
        if self.night_preview_active {
            unsafe { KillTimer(self.main_part, T_NIGHT_CLEAR) };
        }
        let r = self.night.toggle();
        if let Ok(s) = &r {
            self.start_slide(Slide::Night, s.on);
        }
        // set_on clears field 70 first; after a failure ask the registry (unknown counts as set, the exit clears it)
        self.night_preview_active = if r.is_ok() { false } else { self.night.preview_set().unwrap_or(true) };
        if r.is_ok() {
            self.night_clear_tries = 0;
        } else {
            self.retry_preview_clear();
        }
        self.osd_kind = match &r {
            Ok(s) => Osd::Night(s.on.then_some(s.strength)),
            Err(_) => Osd::NightFailed,
        };
        self.night_done(r, source);
    }

    /// Writes `v` right now (with field 70 live preview while Night light is on) and optionally finishes the drag.
    fn write_strength_now(&mut self, v: u8, finish: bool) {
        unsafe {
            KillTimer(self.main_part, T_NIGHT);
            KillTimer(self.main_part, T_NIGHT_CLEAR);
        }
        self.night_write_ms = now_ms();
        let unchanged = self.night_status.as_ref().is_ok_and(|s| s.strength == v) && !self.night_failed;
        if unchanged && !(finish && self.night_preview_active) {
            if finish {
                self.finish_strength_osd();
            }
            return;
        }
        if unchanged && finish && self.night_preview_active {
            unsafe { SetTimer(self.main_part, T_NIGHT_CLEAR, night_light::PREVIEW_PULSE_MS as u32, null()) };
            self.finish_strength_osd();
            return;
        }
        match self.night.set_strength_preview(v) {
            Ok((s, preview_on)) => {
                self.night_status = Ok(s);
                self.night_failed = false;
                self.night_preview_active = preview_on;
                self.night_clear_tries = 0;
                if finish {
                    if preview_on {
                        unsafe { SetTimer(self.main_part, T_NIGHT_CLEAR, night_light::PREVIEW_PULSE_MS as u32, null()) };
                    }
                    self.finish_strength_osd();
                }
            }
            Err(e) => {
                logfile::write(&format!("Windows Night light strength {v} % failed: {}", e.text()));
                self.night_status = self.night.status();
                self.night_failed = true;
                // the write may have gone through before the failure (read back, status): ask the registry, so the
                // timer or the exit still clears a flag that is there (unknown counts as there)
                self.night_preview_active = self.night.preview_set().unwrap_or(true);
                if finish && self.night_preview_active {
                    unsafe { SetTimer(self.main_part, T_NIGHT_CLEAR, night_light::PREVIEW_PULSE_MS as u32, null()) };
                }
                self.osd_kind = Osd::NightFailed;
                self.redraw_panel();
                self.redraw_settings();
            }
        }
    }

    /// A switch changed: its knob slides for 150 ms in a visible panel or settings window (not with animations off in
    /// Windows, not in snapshots).
    fn start_slide(&mut self, which: Slide, to_on: bool) {
        let visible = self.panel_shown || self.settings_window != 0;
        if !visible || matches!(self.mode, Mode::Snapshot { .. }) || !animations_on() {
            return;
        }
        self.slide = Some((which, now_ms(), to_on));
        unsafe { SetTimer(self.main_part, T_ANIM, 16, null()) };
    }

    /// Knob position of a switch now: sliding, or simply on (1) or off (0).
    fn switch_pos(&self, which: Slide, on: bool) -> f32 {
        match self.slide {
            Some((w, t0, to_on)) if w == which && to_on == on => switch_progress(now_ms().saturating_sub(t0), to_on),
            _ => f32::from(u8::from(on)),
        }
    }

    /// T_ANIM: the next frame of a sliding knob; the last one ends the timer.
    fn on_slide_timer(&mut self) {
        let done = self.slide.is_none_or(|(_, t0, _)| now_ms().saturating_sub(t0) >= SWITCH_MS);
        if done {
            self.slide = None;
            unsafe { KillTimer(self.main_part, T_ANIM) };
        }
        self.redraw_panel();
        self.redraw_settings();
    }

    /// T_NIGHT: the coalesced strength write is due.
    fn on_night_timer(&mut self, ef: &mut Vec<Effect>) {
        unsafe { KillTimer(self.main_part, T_NIGHT) };
        if let Some(v) = self.night_pending.take() {
            let finish = std::mem::take(&mut self.night_finish_pending);
            let show_osd = std::mem::take(&mut self.night_osd_on_write);
            self.write_strength_now(v, finish);
            if finish {
                self.redraw_panel();
                self.redraw_settings();
                if show_osd {
                    ef.push(Effect::Osd);
                }
            }
        }
    }

    /// T_NIGHT_CLEAR: the drag ended, field 70 goes off (not while a new drag or a write is still on its way).
    fn on_night_clear_timer(&mut self, ef: &mut Vec<Effect>) {
        unsafe { KillTimer(self.main_part, T_NIGHT_CLEAR) };
        if !self.night_preview_active || self.night_shown.is_some() || self.night_pending.is_some() {
            return;
        }
        match self.night.clear_preview() {
            Ok(s) => {
                self.night_preview_active = false;
                self.night_clear_tries = 0;
                self.night_status = Ok(s);
            }
            Err(e) => {
                logfile::write(&format!("Windows Night light preview clear failed: {}", e.text()));
                // the flag may still be there: kept as set (unknown too) and tried again a few times, the exit or the
                // next drag clears it too. The OSD shows the first failure only.
                self.night_preview_active = self.night.preview_set().unwrap_or(true);
                self.night_status = self.night.status();
                self.night_failed = true;
                let first = self.night_clear_tries == 0;
                self.retry_preview_clear();
                self.redraw_panel();
                self.redraw_settings();
                if first {
                    self.osd_kind = Osd::NightFailed;
                    ef.push(Effect::Osd);
                }
            }
        }
    }

    /// After a failed change the preview flag may still be set: T_NIGHT_CLEAR tries again in a second, at most
    /// NIGHT_CLEAR_TRIES times in a row (a success starts the count again).
    fn retry_preview_clear(&mut self) {
        if self.night_preview_active && self.night_clear_tries < NIGHT_CLEAR_TRIES {
            self.night_clear_tries += 1;
            unsafe { SetTimer(self.main_part, T_NIGHT_CLEAR, NIGHT_SLOW_MS as u32, null()) };
        }
    }

    /// The Night light part of the exit and of a sign-out or shutdown: a strength still waiting is written (and the
    /// preview flag cleared after it), otherwise a preview flag still set is cleared, so field 70 never stays behind.
    fn flush_night(&mut self) {
        unsafe {
            KillTimer(self.main_part, T_NIGHT);
            KillTimer(self.main_part, T_NIGHT_CLEAR);
        }
        self.night_finish_pending = false;
        self.night_osd_on_write = false;
        if let Some(v) = self.night_pending.take().or_else(|| self.night_shown.take()) {
            match self.night.set_strength(v) {
                Ok(_) => self.night_preview_active = false,
                Err(e) => {
                    logfile::write(&format!("Windows Night light strength {v} % on exit failed: {}", e.text()));
                    self.night_preview_active = self.night.preview_set().unwrap_or(true);
                }
            }
        } else if self.night_preview_active {
            let rem = night_light::PREVIEW_PULSE_MS.saturating_sub(now_ms().saturating_sub(self.night_write_ms));
            night_light::thread_pause(rem);
            match self.night.clear_preview() {
                Ok(_) => self.night_preview_active = false,
                Err(e) => {
                    logfile::write(&format!("Windows Night light preview clear on exit failed: {}", e.text()));
                    self.night_preview_active = self.night.preview_set().unwrap_or(true);
                }
            }
        }
    }

    fn finish_strength_osd(&mut self) {
        self.osd_kind = match &self.night_status {
            Ok(s) if !self.night_failed => {
                logfile::write(&format!("Windows Night light strength {} % ({} K)", s.strength, s.kelvin));
                Osd::Night(Some(s.strength))
            }
            _ => Osd::NightFailed,
        };
    }

    /// Strength from a slider (panel or settings). Coalesced by `night_write_wait_ms` so the live preview stays smooth
    /// during short drags while keeping the CloudStore stamp bounded near the clock on long drags and rapid clicks.
    /// Returns true when the write ran now (so a finished drag can show the OSD right away).
    fn apply_strength(&mut self, v: u8, finish: bool, want_osd: bool) -> bool {
        let wait = night_write_wait_ms(now_ms().saturating_sub(self.night_write_ms), self.night.stamp_ahead_s(), self.night_on());
        if wait > 0 {
            if self.night_pending.is_none() {
                unsafe { SetTimer(self.main_part, T_NIGHT, wait, null()) };
            }
            if self.night_preview_active {
                unsafe { KillTimer(self.main_part, T_NIGHT_CLEAR) };
            }
            self.night_pending = Some(v);
            if finish {
                self.night_finish_pending = true;
                self.night_osd_on_write |= want_osd;
            }
            return false;
        }
        self.night_pending = None;
        self.night_finish_pending = false;
        self.night_osd_on_write = false;
        self.write_strength_now(v, finish);
        true
    }

    /// A slider moved to strength `v`: shown at once, written coalesced.
    fn change_strength(&mut self, v: u8) {
        if self.night_shown == Some(v) || self.night_error() {
            return;
        }
        self.night_shown = Some(v);
        self.apply_strength(v, false, false);
    }

    /// End of a strength drag: writes the last value (or defers it to T_NIGHT if within the throttle window) and
    /// schedules T_NIGHT_CLEAR to turn field 70 off without blocking the UI thread. Returns true when the OSD should show now.
    fn end_strength_drag(&mut self, want_osd: bool) -> bool {
        let Some(v) = self.night_shown.take() else { return false };
        let show_now = if self.night_pending.is_some() || !self.night_status.as_ref().is_ok_and(|s| s.strength == v) {
            self.apply_strength(v, true, want_osd) && want_osd
        } else {
            if self.night_preview_active {
                let rem = night_light::PREVIEW_PULSE_MS.saturating_sub(now_ms().saturating_sub(self.night_write_ms)).max(1) as u32;
                unsafe { SetTimer(self.main_part, T_NIGHT_CLEAR, rem, null()) };
            }
            self.finish_strength_osd();
            want_osd
        };
        self.redraw_panel();
        self.redraw_settings();
        show_now
    }

    fn save_state(&self) {
        if let Some(c) = &self.state_path {
            self.saved(c, config::save_state(c, &self.state));
        }
    }

    fn save_config(&self) {
        if let Some(c) = &self.config_path {
            self.saved(c, config::save(c, &self.settings));
        }
    }

    /// A failed write goes to the log and stays visible in the settings window; nothing pretends to be saved.
    fn saved(&self, path: &std::path::Path, r: std::io::Result<()>) {
        let next = save_error_text(path, &r).map(|e| self.tf(T::SaveFailed, &[&e]));
        if *self.save_error.borrow() != next {
            // once per change, so a locked file does not fill the log on every slider step
            if let Some(e) = &next {
                logfile::write(e);
            }
            *self.save_error.borrow_mut() = next;
            self.redraw_settings();
        }
    }

    // --- tray, hotkeys, hook ---

    fn nid(&self) -> NOTIFYICONDATAW {
        let mut d: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        d.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        d.hWnd = self.main_part;
        d.uID = 1;
        d
    }

    fn add_tray_icon(&mut self) {
        if !self.is_normal() && !self.demo_tray {
            return;
        }
        let mut d = self.nid();
        d.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        d.uCallbackMessage = WM_TRAY;
        d.hIcon = self.tray_icon;
        d.szTip = to_array(TITLE);
        self.tray = unsafe { Shell_NotifyIconW(NIM_ADD, &mut d) } != 0;
        if !self.tray {
            // the icon is already there (for example after a theme change): only refresh
            self.tray = unsafe { Shell_NotifyIconW(NIM_MODIFY, &mut d) } != 0;
        }
        self.refresh_tray_rect();
    }

    fn remove_tray_icon(&mut self) {
        if self.tray {
            let mut d = self.nid();
            unsafe { Shell_NotifyIconW(NIM_DELETE, &mut d) };
            self.tray = false;
        }
    }

    fn refresh_tip(&self) {
        if !self.tray {
            return;
        }
        let parts: Vec<String> =
            self.monitors.iter().map(|m| format!("{} {}", self.label(m), m.brightness.map(|v| self.pct(v)).unwrap_or_else(|| "?".into()))).collect();
        let mut d = self.nid();
        d.uFlags = NIF_TIP;
        d.szTip = to_array(&self.tf(T::TrayTip, &[&parts.join(", ")]));
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &mut d) };
    }

    fn tray_rect(&self) -> Option<RECT> {
        if !self.tray {
            return None;
        }
        let id = NOTIFYICONIDENTIFIER { cbSize: std::mem::size_of::<NOTIFYICONIDENTIFIER>() as u32, hWnd: self.main_part, uID: 1, guidItem: GUID::default() };
        let mut r = RECT::default();
        (unsafe { Shell_NotifyIconGetRect(&id, &mut r) } == 0 && r.right > r.left).then_some(r)
    }

    fn refresh_tray_rect(&self) {
        if let Some(r) = self.tray_rect() {
            HOOK_L.store(r.left, Ordering::Relaxed);
            HOOK_T.store(r.top, Ordering::Relaxed);
            HOOK_R.store(r.right, Ordering::Relaxed);
            HOOK_B.store(r.bottom, Ordering::Relaxed);
        }
    }

    fn hook_on(&mut self) {
        HAK_PREC.store(false, Ordering::Relaxed);
        if self.hook == 0 && self.is_normal() {
            HOOK_WINDOW.store(self.main_part, Ordering::Relaxed);
            HOOK_EVENT.store(now_ms(), Ordering::Relaxed);
            self.hook = unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), GetModuleHandleW(null()), 0) };
        }
    }

    fn hook_off(&mut self) {
        if self.hook != 0 {
            unsafe { UnhookWindowsHookEx(self.hook) };
            self.hook = 0;
        }
    }

    fn register_hotkeys(&mut self) {
        if !self.is_normal() || self.closing {
            return;
        }
        self.unregister_hotkeys();
        for i in 0..HOTKEY_COUNT {
            let s = self.settings.hotkeys[i];
            // a turned off hotkey ("" in config.json) is not registered and is not a conflict; the two on and off hotkeys
            // do not repeat while held (MOD_NOREPEAT), so holding Ctrl+Alt+End does not switch the Night light again and again
            let mods = hotkey_mods(i, s.mods);
            self.hotkeys_ok[i] = s.is_none() || unsafe { RegisterHotKey(self.main_part, i as i32 + 1, mods, s.vk) } != 0;
        }
    }

    fn unregister_hotkeys(&mut self) {
        for i in 0..HOTKEY_COUNT {
            unsafe { UnregisterHotKey(self.main_part, i as i32 + 1) };
        }
    }

    fn on_hotkey(&mut self, id: usize, ef: &mut Vec<Effect>) {
        let step = 10;
        match id.wrapping_sub(1) {
            HK_ALL_UP | HK_ALL_DOWN => {
                self.step_all(if id - 1 == HK_ALL_UP { step } else { -step });
                self.osd_kind = Osd::All;
                ef.push(Effect::Osd);
            }
            HK_ONE_UP | HK_ONE_DOWN => {
                if let Some(i) = self.monitor_under_mouse() {
                    self.step_one(i, if id - 1 == HK_ONE_UP { step } else { -step });
                    self.osd_kind = Osd::One(i);
                    ef.push(Effect::Osd);
                }
            }
            HK_EVENING => {
                self.toggle_evening();
                self.osd_kind = Osd::Evening(self.settings.evening.enabled);
                ef.push(Effect::Osd);
            }
            HK_NIGHT => {
                self.toggle_night("by hotkey");
                ef.push(Effect::Osd);
            }
            _ => {}
        }
    }

    /// Releases the hook, hotkeys, icon and stops the monitor threads (they release their handles via DestroyPhysicalMonitors).
    fn cleanup(&mut self) {
        if self.is_normal() && !self.closing {
            logfile::write("dimlark exits");
            session_notifications(self.main_part, false);
        }
        // a strength still waiting for its write is written (and preview cleared so field 70 never stays stuck)
        self.flush_night();
        self.closing = true;
        self.hook_off();
        self.unregister_hotkeys();
        self.remove_tray_icon();
        for m in &self.monitors {
            if let Some(w) = &m.worker {
                w.stop();
            }
        }
        let until = Instant::now() + Duration::from_millis(1500);
        for m in &self.monitors {
            if let Some(w) = &m.worker {
                w.wait(until);
            }
        }
        self.monitors.clear();
        self.save_state();
    }

    // --- panel ---

    fn schedule_trim(&self) {
        unsafe { SetTimer(self.main_part, T_TRIM, 3000, null()) };
    }

    fn redraw_panel(&self) {
        if self.panel != 0 {
            unsafe { InvalidateRect(self.panel, null(), 0) };
        }
    }

    fn redraw_settings(&self) {
        if self.settings_window != 0 {
            unsafe { InvalidateRect(self.settings_window, null(), 0) };
        }
    }

    /// Panel position (logic::panel_position): above the tray icon, right edge at the right edge of the icon, 12 px above
    /// the taskbar; icon under ^ or an error: bottom right corner of the work area of the monitor with the taskbar. Scale of that
    /// monitor. Test modes (no icon) also go to the bottom right corner, never top left.
    fn prepare_panel(&mut self) -> (HWND, i32, i32, i32, i32) {
        let n = self.monitors.len();
        let bounds = |r: RECT| (r.left, r.top, r.right, r.bottom);
        let tray_hwnd = unsafe { FindWindowW(ws("Shell_TrayWnd").as_ptr(), null()) };
        let mut lr = RECT::default();
        let tray = (tray_hwnd != 0 && unsafe { GetWindowRect(tray_hwnd, &mut lr) } != 0 && lr.right > lr.left).then(|| bounds(lr));
        let hmon = unsafe {
            if tray_hwnd != 0 {
                MonitorFromWindow(tray_hwnd, MONITOR_DEFAULTTOPRIMARY)
            } else {
                MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY)
            }
        };
        let icon = if self.is_normal() { self.tray_rect().map(bounds) } else { None };
        let s = if self.is_normal() { monitor_scale(hmon) } else { self.forced_scale.unwrap_or_else(|| monitor_scale(hmon)) };
        self.panel_scale = s;
        let (w, h) = ((PW * s).round() as i32, (panel_height(n) * s).round() as i32);
        let border = (12.0 * s).round() as i32;
        let (x, y) = match monitor_work_area(hmon) {
            Some((_, worker)) => panel_position(icon, tray, bounds(worker), w, h, border),
            None => {
                // no monitor data: bottom right corner of the main monitor
                let (sw, sh) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
                panel_position(None, None, (0, 0, sw, sh - (48.0 * s) as i32), w, h, border)
            }
        };
        if self.is_normal() {
            self.read_all();
        }
        self.canvas[0] = None;
        self.redraw_panel();
        (self.panel, x, y, w, h)
    }

    fn panel_element(&self, x: f32, y: f32) -> Option<Element> {
        let n = self.monitors.len();
        if (41.0..81.0).contains(&y) && (MAIN_X0 - 12.0..MAIN_X1 + 12.0).contains(&x) {
            return Some(Element::Main);
        }
        for i in 0..n {
            let y0 = monitor_y(i);
            if (y0..y0 + 52.0).contains(&y) && (MON_X0 - 12.0..MON_X1 + 12.0).contains(&x) {
                return Some(Element::Mon(i));
            }
        }
        let yv = evening_y(n);
        if (yv - 4.0..yv + 40.0).contains(&y) && (1.0..PW - 1.0).contains(&x) {
            return Some(Element::Evening);
        }
        let yn = night_y(n);
        let cy = strength_cy(n);
        if !self.night_error() && (cy - 12.0..cy + 12.0).contains(&y) && (STRENGTH_X0 - 12.0..STRENGTH_X1 + 12.0).contains(&x) {
            return Some(Element::Strength);
        }
        if (yn - 4.0..yn + 60.0).contains(&y) && (1.0..PW - 1.0).contains(&x) {
            return Some(Element::Night);
        }
        let yp = footer_y(n);
        if (yp + 9.0..yp + 41.0).contains(&y) && (315.0..351.0).contains(&x) {
            return Some(Element::Gear);
        }
        None
    }

    /// Row under the cursor for the wheel over the panel (wheel_target).
    fn wheel_row(&self, x: f32, y: f32) -> Option<Element> {
        wheel_target(self.monitors.len(), x, y, self.night_error())
    }

    /// The wheel over the strength slider: one step of the wheel setting, written like a short drag (coalesced, then the
    /// preview flag is cleared). Returns true when the OSD should show now.
    fn wheel_strength(&mut self, step: i32) -> bool {
        let Some(cur) = self.night_strength() else { return false };
        let v = (cur as i32 + step).clamp(0, 100) as u8;
        if v == cur {
            return false;
        }
        self.change_strength(v);
        self.redraw_band(strength_band(self.monitors.len()));
        self.end_strength_drag(true)
    }

    fn panel_focus_order(&self) -> Vec<Element> {
        let mon_ok: Vec<bool> = self.monitors.iter().map(|m| m.brightness.is_some()).collect();
        panel_focus_order(mon_ok.iter().any(|&b| b), &mon_ok, self.night_error())
    }

    /// Moves the keyboard focus of the panel (`ring`: shown, after a key) and redraws the old and the new place.
    fn set_focus(&mut self, e: Option<Element>, ring: bool) {
        if e == self.focus && ring == self.focus_ring {
            return;
        }
        let old = self.focus;
        self.focus = e;
        self.focus_ring = ring;
        self.redraw_element(old);
        self.redraw_element(e);
    }

    /// Keys in the panel: Tab and Shift+Tab move the focus, arrows 1%, Page Up and Down 10%, Home and End the ends of
    /// a slider, Space and Enter switch or open, Esc hides the panel. The strength is written like the wheel (coalesced).
    fn panel_key(&mut self, vk: usize, ef: &mut Vec<Effect>) {
        if vk == VK_ESCAPE {
            ef.push(Effect::HidePanel);
            return;
        }
        let order = self.panel_focus_order();
        let cur = self.focus.filter(|f| order.contains(f));
        if vk == VK_TAB {
            let back = unsafe { GetKeyState(VK_SHIFT) } < 0;
            self.set_focus(next_focus(&order, cur, back), true);
            return;
        }
        let Some(f) = cur else {
            // nothing focused yet: an arrow shows the focus on the first control, like Tab
            if matches!(vk, VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN) {
                self.set_focus(order.first().copied(), true);
            }
            return;
        };
        self.set_focus(Some(f), true);
        let activate = vk == VK_SPACE || vk == VK_RETURN;
        match f {
            Element::Main => {
                if let Some(cur) = self.main_value() {
                    if let Some(v) = slider_key(vk, cur, 1, 10) {
                        self.step_all(v - cur);
                    }
                }
            }
            Element::Mon(i) => {
                if let Some(cur) = self.monitors.get(i).and_then(|m| m.brightness) {
                    if let Some(v) = slider_key(vk, cur, 1, 10) {
                        self.step_one(i, v - cur);
                    }
                }
            }
            Element::Strength => {
                if let Some(cur) = self.night_strength().map(i32::from) {
                    if let Some(v) = slider_key(vk, cur, 1, 10) {
                        if self.wheel_strength(v - cur) {
                            ef.push(Effect::Osd);
                        }
                    }
                }
            }
            Element::Evening if activate => self.toggle_evening(),
            Element::Night if activate && self.night_error() => ef.push(Effect::OpenNightSettings),
            Element::Night if activate => {
                self.toggle_night("in the panel");
                if self.night_failed {
                    ef.push(Effect::Osd);
                }
            }
            Element::Gear if activate => {
                ef.push(Effect::HidePanel);
                ef.push(Effect::Config);
            }
            _ => {}
        }
    }

    /// Dragging: writes and redraws only when the value changes (a move of less than 1 % does nothing).
    fn drag(&mut self, x: f32) {
        match self.dragging {
            Some(Element::Main) => {
                let Some(v) = drag_change(self.dragged, x, MAIN_X0, MAIN_X1) else { return };
                self.dragged = v;
                let h = self.all_slider.to_average(v);
                self.apply_all_slider(h);
                self.manual_change();
                self.redraw_band(MAIN_BAND);
            }
            Some(Element::Mon(i)) => {
                let Some(v) = self.monitors.get(i).and_then(|m| m.brightness).and_then(|j| drag_change(j, x, MON_X0, MON_X1)) else { return };
                if self.set(i, v) {
                    self.rebuild_all_slider();
                    self.manual_change();
                }
            }
            Some(Element::Strength) => {
                let before = self.night_shown;
                self.change_strength(strength_from_x(x, STRENGTH_X0, STRENGTH_X1));
                if self.night_shown != before {
                    self.redraw_band(strength_band(self.monitors.len()));
                }
            }
            _ => {}
        }
    }

    /// Redraws a band of the panel (y from, y to in CSS units); only that band is drawn and copied to the screen.
    /// During a drag at most 60 times per second: earlier changes are coalesced and redrawn by a timer.
    fn redraw_band(&mut self, (y0, y1): (f32, f32)) {
        if self.panel == 0 {
            return;
        }
        let t = now_ms();
        if self.dragging.is_some() {
            let band = self.pending_band.map_or((y0, y1), |(a, b)| (a.min(y0), b.max(y1)));
            let o = t.saturating_sub(self.drawn_ms);
            if o < SNAPSHOT_MS {
                if self.pending_band.is_none() {
                    unsafe { SetTimer(self.main_part, T_DRAW, (SNAPSHOT_MS - o) as u32, null()) };
                }
                self.pending_band = Some(band);
                return;
            }
            self.pending_band = None;
            self.drawn_ms = t;
            self.invalidate(band);
            return;
        }
        self.invalidate((y0, y1));
    }

    fn invalidate(&self, (y0, y1): (f32, f32)) {
        let s = self.panel_scale;
        let r = RECT { left: 0, top: (y0 * s).floor() as i32, right: (PW * s).ceil() as i32 + 1, bottom: (y1 * s).ceil() as i32 + 1 };
        unsafe { InvalidateRect(self.panel, &r, 0) };
    }

    /// T_DRAW timer or end of drag: the deferred band is redrawn.
    fn finish_draw(&mut self) {
        unsafe { KillTimer(self.main_part, T_DRAW) };
        if let Some(p) = self.pending_band.take() {
            self.drawn_ms = now_ms();
            if self.panel != 0 {
                self.invalidate(p);
            }
        }
    }

    fn redraw_element(&mut self, p: Option<Element>) {
        let n = self.monitors.len();
        match p {
            Some(Element::Main) => self.redraw_band(MAIN_BAND),
            Some(Element::Mon(i)) => self.redraw_band(monitor_band(i)),
            Some(Element::Evening) => self.redraw_band((evening_y(n) - 6.0, evening_y(n) + 42.0)),
            Some(Element::Night) => self.redraw_band((night_y(n) - 6.0, night_y(n) + 66.0)),
            Some(Element::Strength) => self.redraw_band(strength_band(n)),
            Some(Element::Gear) => self.redraw_band((footer_y(n), panel_height(n))),
            None => {}
        }
    }

    fn panel_message(&mut self, msg: u32, wp: WPARAM, lp: LPARAM, ef: &mut Vec<Effect>) -> Option<LRESULT> {
        let s = self.panel_scale.max(0.5);
        let (x, y) = ((lp & 0xFFFF) as i16 as f32 / s, ((lp >> 16) & 0xFFFF) as i16 as f32 / s);
        match msg {
            WM_LBUTTONDOWN => {
                let hit = self.panel_element(x, y);
                // a click moves the focus there and hides the ring (it shows again with the next key)
                self.set_focus(hit.or(self.focus), false);
                match hit {
                    Some(p @ (Element::Main | Element::Mon(_))) => {
                        if let Element::Mon(i) = p {
                            if self.monitors[i].brightness.is_none() {
                                return Some(0);
                            }
                        }
                        if p == Element::Main {
                            if self.all_idx.is_empty() {
                                return Some(0);
                            }
                            self.dragged = self.main_value().unwrap_or(50);
                        }
                        self.dragging = Some(p);
                        ef.push(Effect::Capture(self.panel));
                        self.drag(x);
                        self.redraw_element(Some(p));
                    }
                    Some(Element::Evening) => self.toggle_evening(),
                    Some(Element::Night) if self.night_error() => ef.push(Effect::OpenNightSettings),
                    Some(Element::Night) => {
                        self.toggle_night("in the panel");
                        if self.night_failed {
                            ef.push(Effect::Osd);
                        }
                    }
                    Some(Element::Strength) => {
                        self.dragging = Some(Element::Strength);
                        ef.push(Effect::Capture(self.panel));
                        self.drag(x);
                        self.redraw_element(Some(Element::Strength));
                    }
                    Some(Element::Gear) => {
                        ef.push(Effect::HidePanel);
                        ef.push(Effect::Config);
                    }
                    None => {}
                }
                Some(0)
            }
            WM_MOUSEMOVE => {
                if self.dragging.is_some() {
                    self.drag(x);
                } else {
                    let h = self.panel_element(x, y);
                    if h != self.hover {
                        self.redraw_element(self.hover);
                        self.redraw_element(h);
                        self.hover = h;
                    }
                    if !self.tracking_leave {
                        let mut t = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: self.panel,
                            dwHoverTime: 0,
                        };
                        unsafe { TrackMouseEvent(&mut t) };
                        self.tracking_leave = true;
                    }
                }
                Some(0)
            }
            WM_MOUSELEAVE => {
                self.tracking_leave = false;
                if let Some(p) = self.hover.take() {
                    self.redraw_element(Some(p));
                }
                Some(0)
            }
            WM_LBUTTONUP => {
                if let Some(p) = self.dragging {
                    self.drag(x);
                    self.dragging = None;
                    ef.push(Effect::Release);
                    if p == Element::Strength && self.end_strength_drag(true) {
                        ef.push(Effect::Osd);
                    }
                    self.finish_draw();
                    // main slider: after release it shows the average of the real values
                    self.redraw_element(Some(p));
                    self.redraw_band(MAIN_BAND);
                }
                Some(0)
            }
            WM_CAPTURECHANGED => {
                if lp != self.panel {
                    if let Some(p) = self.dragging.take() {
                        if p == Element::Strength {
                            self.end_strength_drag(false);
                        }
                        self.finish_draw();
                        self.redraw_element(Some(p));
                        self.redraw_band(MAIN_BAND);
                    }
                }
                Some(0)
            }
            WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                let mut p = POINT { x: (lp & 0xFFFF) as i16 as i32, y: ((lp >> 16) & 0xFFFF) as i16 as i32 };
                unsafe { ScreenToClient(self.panel, &mut p) };
                let d = ((wp >> 16) & 0xFFFF) as i16 as i32;
                let steps = self.wheel.add(d, msg == WM_MOUSEHWHEEL);
                if steps != 0 {
                    let step = steps * self.settings.step;
                    match self.wheel_row(p.x as f32 / s, p.y as f32 / s) {
                        Some(Element::Mon(i)) => self.step_one(i, step),
                        Some(Element::Strength) => {
                            if self.wheel_strength(step) {
                                ef.push(Effect::Osd);
                            }
                        }
                        Some(_) => self.step_all(step),
                        None => {}
                    }
                }
                Some(0)
            }
            WM_KEYDOWN => {
                self.panel_key(wp, ef);
                Some(0)
            }
            WM_ACTIVATE => {
                if wp & 0xFFFF == WA_INACTIVE && self.is_normal() {
                    self.switch.focus_lost(self.panel_shown, now_ms());
                    ef.push(Effect::HidePanel);
                }
                Some(0)
            }
            WM_DPICHANGED => Some(0),
            // Alt+F4 over the panel only hides it; in measuring mode it ends the test app
            WM_CLOSE => {
                ef.push(if self.is_normal() { Effect::HidePanel } else { Effect::End });
                Some(0)
            }
            _ => None,
        }
    }

    /// A window text in the current language.
    fn t(&self, key: T) -> &'static str {
        i18n::text(self.lang, key)
    }

    /// A window text with its `{0}`, `{1}`, ... filled.
    fn tf(&self, key: T, args: &[&str]) -> String {
        i18n::fmt(self.lang, key, args)
    }

    /// "57%" or "57 %".
    fn pct(&self, v: i32) -> String {
        i18n::percent(self.lang, v)
    }

    /// Monitors that can have a morning level (a monitor without DDC/CI has none): indices into the list.
    fn day_monitors(&self) -> Vec<usize> {
        (0..self.monitors.len()).filter(|&i| !(self.monitors[i].error.is_some() && self.monitors[i].brightness.is_none())).collect()
    }

    /// Position of a monitor in the window language ("Left 2" in English).
    fn label(&self, m: &Monitor) -> String {
        i18n::position_label(self.lang, &m.name)
    }

    /// Second line of a monitor: model, or an error (red).
    fn monitor_label(&self, m: &Monitor) -> (String, bool) {
        if m.write_failed {
            (self.t(T::WriteFailed).to_string(), true)
        } else if m.error.is_some() && m.brightness.is_none() {
            (self.t(T::DdcUnavailable).to_string(), true)
        } else {
            (m.info.model.clone(), false)
        }
    }

    /// Content key of the static layer of the panel: when it changes, the layer is drawn again.
    fn static_key(&self, s: f32, w: i32, h: i32) -> String {
        let hover = match self.hover {
            Some(p @ (Element::Evening | Element::Night | Element::Gear)) => Some(p),
            _ => None,
        };
        let mon: Vec<String> = self.monitors.iter().map(|m| format!("{}/{:?}/{:?}", m.name, self.monitor_label(m), m.info.layout)).collect();
        format!(
            "{s}|{w}x{h}|{:?}|{:?}|{hover:?}|{}|{}|{}|{:?}|{}|{:?}|{:?}",
            self.lang,
            self.f,
            mon.join(";"),
            self.evening_label(),
            self.settings.evening.enabled,
            (self.settings.hotkeys[HK_ALL_UP], self.settings.hotkeys[HK_ALL_DOWN]),
            self.night_on(),
            (self.night_error(), self.night_status.as_ref().is_ok_and(|s| s.schedule)),
            self.slide.map(|(w, t0, _)| (w, now_ms().saturating_sub(t0).min(SWITCH_MS)))
        )
    }

    /// The panel without sliders and percentages (drawn only on open and on a content change, not while dragging).
    fn draw_panel_static(&self, k: &K) {
        let f = k.f;
        let ps = k.ps;
        let n = self.monitors.len();
        let h = panel_height(n);
        k.fill(0.0, 0.0, PW, h, f.surface);
        let yp = footer_y(n);
        k.fill(0.0, yp, PW, h - yp, f.footer);
        k.fill(0.0, yp, PW, 1.0, f.line);
        // heading and the main slider
        k.icon(&ps.ik16, f.text, GLYPH_SUN, 17.0, 17.0, 16.0, 20.0);
        k.text(&ps.t14b, f.text, self.t(T::AllMonitors), 41.0, 17.0, 220.0, 20.0, DT_LEFT);
        k.icon(&ps.ik12, f.text, GLYPH_SUN, 17.0, 41.0, 20.0, 40.0);
        k.icon(&ps.ik16, f.text, GLYPH_SUN, 323.0, 41.0, 20.0, 40.0);
        k.text(&ps.t12, f.text2, self.t(T::AllMonitorsHint), 17.0, 81.0, 326.0, 16.0, DT_LEFT);
        k.fill(1.0, 109.0, PW - 2.0, 1.0, f.line);
        // monitors
        let layout: Vec<Layout> = self.monitors.iter().map(|m| m.info.layout).collect();
        for (i, m) in self.monitors.iter().enumerate() {
            let cy = monitor_y(i) + 26.0;
            layout_map(k, 17.0, cy - 13.0, 34.0, 26.0, &layout, Some(i));
            k.text(&ps.t14, f.text, &self.label(m), 61.0, cy - 17.0, 104.0, 18.0, DT_LEFT | DT_END_ELLIPSIS);
            let (model, error) = self.monitor_label(m);
            // a monitor without a value has no slider: its error text may use the slider's room
            let wl = if m.brightness.is_none() { 236.0 } else { 108.0 };
            k.text(&ps.t12, if error { f.error } else { f.text2 }, &model, 61.0, cy + 1.0, wl, 16.0, DT_LEFT | DT_END_ELLIPSIS);
        }
        if n == 0 {
            k.text(&ps.t14, f.text2, self.t(T::NoDdcMonitor), 17.0, monitor_y(0) + 6.0, 326.0, 20.0, DT_LEFT);
            k.text(&ps.t12, f.text2, self.t(T::NoDdcHint), 17.0, monitor_y(0) + 26.0, 326.0, 16.0, DT_LEFT | DT_END_ELLIPSIS);
        }
        let yc = monitor_y(n.max(1)) + 12.0;
        k.fill(1.0, yc, PW - 2.0, 1.0, f.line);
        // evening
        let yv = evening_y(n);
        if self.hover == Some(Element::Evening) {
            k.shape(5.0, yv - 4.0, PW - 10.0, 44.0, 4.0, f.above);
        }
        k.icon(&ps.ik16, f.text, GLYPH_MOON, 17.0, yv, 20.0, 36.0);
        k.text(&ps.t14, f.text, self.t(T::EveningDimming), 49.0, yv, 240.0, 20.0, DT_LEFT);
        let mut caption = self.evening_label();
        if k.width(&ps.t12, &caption) > 242.0 && caption == self.evening_label_text(false) {
            caption = self.evening_label_text(true);
        }
        // ends at least 12 DIP before the switch
        k.text(&ps.t12, f.text2, &caption, 49.0, yv + 20.0, 242.0, 16.0, DT_LEFT | DT_END_ELLIPSIS);
        switch_at(k, 303.0, yv + 8.0, self.switch_pos(Slide::Evening, self.settings.evening.enabled));
        // night light: title, "schedule in Windows" next to it when Windows has its schedule on, and the switch; the caption
        // with the strength and the slider are in the dynamic layer (they change while dragging)
        let yn = night_y(n);
        if self.hover == Some(Element::Night) {
            k.shape(5.0, yn - 4.0, PW - 10.0, 68.0, 4.0, f.above);
        }
        k.icon(&ps.ik16, f.text, GLYPH_NIGHT, 17.0, yn, 20.0, 36.0);
        let title = self.t(T::NightLight);
        k.text(&ps.t14, f.text, title, 49.0, yn, 240.0, 20.0, DT_LEFT);
        if !self.night_error() && self.night_status.as_ref().is_ok_and(|s| s.schedule) {
            let x = 49.0 + k.width(&ps.t14, title) + 8.0;
            let hint = self.t(T::NightScheduleHint);
            // only when it fits next to the title (the settings show the schedule anyway)
            if x + k.width(&ps.t12, hint) <= 295.0 {
                k.text(&ps.t12, f.text2, hint, x, yn + 2.0, 295.0 - x, 18.0, DT_LEFT);
            }
        }
        if !self.night_error() {
            switch_at(k, 303.0, yn + 8.0, self.switch_pos(Slide::Night, self.night_on()));
        }
        // footer: hotkey hints and settings
        let cy = yp + 25.0;
        let up = self.settings.hotkeys[HK_ALL_UP];
        let down = self.settings.hotkeys[HK_ALL_DOWN];
        let mut x = 17.0;
        x = keys(k, &up.parts(), x, cy, false, f.footer);
        let bend = mix(f.text, f.footer, 0.3);
        k.text(&ps.t12, bend, "/", x, cy - 8.0, 8.0, 16.0, DT_CENTER);
        x += 8.0 + 6.0;
        let d = if down.mods == up.mods { vec![down.parts().pop().unwrap_or_default()] } else { down.parts() };
        x = keys(k, &d, x, cy, false, f.footer);
        k.text(&ps.t12, f.text2, self.t(T::FooterAll), x, cy - 8.0, 120.0, 16.0, DT_LEFT);
        if self.hover == Some(Element::Gear) {
            k.shape(315.0, yp + 9.0, 36.0, 32.0, 4.0, f.above_footer);
        }
        k.icon(&ps.ik16, f.text, GLYPH_GEAR, 315.0, yp + 9.0, 36.0, 32.0);
        // 1 px border
        k.p.outline(Bounds { x: 0, y: 0, w: k.p.w, h: k.p.h }, 1, f.border);
    }

    /// Sliders and percentages above the static layer (only in the redrawn area).
    fn draw_panel_dynamic(&self, k: &K) {
        let f = k.f;
        let ps = k.ps;
        let hl = self.main_value();
        k.text(&ps.t14, f.text, &hl.map(|v| self.pct(v)).unwrap_or_default(), 243.0, 17.0, 100.0, 20.0, DT_RIGHT);
        self.slider(k, MAIN_X0, MAIN_X1, 61.0, hl, true, self.hover == Some(Element::Main) || self.dragging == Some(Element::Main));
        for (i, m) in self.monitors.iter().enumerate() {
            let cy = monitor_y(i) + 26.0;
            if m.brightness.is_none() {
                continue;
            }
            self.slider(k, MON_X0, MON_X1, cy, m.brightness, false, self.hover == Some(Element::Mon(i)) || self.dragging == Some(Element::Mon(i)));
            k.text(&ps.t14, f.text, &m.brightness.map(|v| self.pct(v)).unwrap_or_default(), 297.0, cy - 10.0, 46.0, 20.0, DT_RIGHT);
        }
        // night light: caption with the strength and the slider (muted while the light is off); when Windows Night light
        // cannot be controlled, the error and the way out (a click opens its Windows settings) instead of the slider
        let n = self.monitors.len();
        let yn = night_y(n);
        let cy = strength_cy(n);
        if self.night_error() {
            k.text(&ps.t12, f.error, self.t(T::NightCantControl), 49.0, yn + 20.0, 294.0, 16.0, DT_LEFT | DT_END_ELLIPSIS);
            k.text(&ps.t12, f.accent, self.t(T::NightOpenSettings), 49.0, cy - 8.0, 294.0, 16.0, DT_LEFT | DT_END_ELLIPSIS);
            return;
        }
        let v = self.night_strength().unwrap_or(0);
        k.text(&ps.t12, f.text2, self.t(T::NightWindows), 49.0, yn + 20.0, 252.0, 16.0, DT_LEFT | DT_END_ELLIPSIS);
        let above = self.hover == Some(Element::Strength) || self.dragging == Some(Element::Strength);
        self.strength_slider(k, STRENGTH_X0, STRENGTH_X1, cy, v, above);
        k.text(&ps.t14, self.strength_value_colour(f), &self.pct(v as i32), MON_X1, cy - 10.0, 46.0, 20.0, DT_RIGHT);
    }

    /// The strength value: muted with its slider while the light is off.
    fn strength_value_colour(&self, f: Colors) -> u32 {
        if self.night_on() {
            f.text
        } else {
            f.text2
        }
    }

    /// The Night light strength slider (panel and settings alike): muted while the light is off, like a switch that is
    /// off; the strength can still be set, as in Windows.
    fn strength_slider(&self, k: &K, x0: f32, x1: f32, cy: f32, v: u8, above: bool) {
        if self.night_on() {
            self.slider(k, x0, x1, cy, Some(v as i32), false, above);
            return;
        }
        let f = k.f;
        let cx = x0 + (x1 - x0) * v as f32 / 100.0;
        k.shape(x0, cy - 2.0, x1 - x0, 4.0, 2.0, f.trace);
        k.circle(cx, cy, 10.0, f.thumb_border);
        k.circle(cx, cy, 9.0, f.thumb);
        k.circle(cx, cy, if above { 7.0 } else { 6.0 }, f.off);
    }

    #[allow(clippy::too_many_arguments)]
    fn slider(&self, k: &K, x0: f32, x1: f32, cy: f32, value: Option<i32>, big: bool, above: bool) {
        let f = k.f;
        k.shape(x0, cy - 2.0, x1 - x0, 4.0, 2.0, f.trace);
        let Some(v) = value else { return };
        let p = v.clamp(0, 100) as f32 / 100.0;
        let cx = x0 + (x1 - x0) * p;
        k.shape(x0, cy - 2.0, cx - x0, 4.0, 2.0, f.accent);
        k.circle(cx, cy, 10.0, f.thumb_border);
        k.circle(cx, cy, 9.0, f.thumb);
        let r = if big { 7.0 } else { 6.0 } + if above { 1.0 } else { 0.0 };
        k.circle(cx, cy, r, f.accent);
    }

    // --- indicator (like the Windows volume one) ---

    fn prepare_osd(&mut self) -> (HWND, i32, i32, i32, i32) {
        let hmon = match self.osd_kind {
            Osd::One(i) => self.monitors.get(i).map(|m| m.info.hmon).unwrap_or(0),
            _ => {
                let p = self.tray_rect().map(|r| POINT { x: r.left, y: r.top }).unwrap_or_default();
                unsafe { MonitorFromPoint(p, if self.tray { MONITOR_DEFAULTTONEAREST } else { MONITOR_DEFAULTTOPRIMARY }) }
            }
        };
        let s = if self.is_normal() { monitor_scale(hmon) } else { self.forced_scale.unwrap_or_else(|| monitor_scale(hmon)) };
        self.osd_scale = s;
        let (w, h) = ((osd_width(self.osd_kind) * s).round() as i32, (48.0 * s).round() as i32);
        let (x, y) = match monitor_work_area(hmon) {
            Some((_, p)) => ((p.left + p.right - w) / 2, p.bottom - h - (24.0 * s).round() as i32),
            None => (100, 100),
        };
        self.canvas[2] = None;
        unsafe { InvalidateRect(self.osd, null(), 0) };
        (self.osd, x, y, w, h)
    }

    fn draw_osd(&self, k: &K) {
        let f = k.f;
        let ps = k.ps;
        let w = osd_width(self.osd_kind);
        k.fill(0.0, 0.0, w, 48.0, f.surface);
        // a text indicator: the icon and the text centred together, so a short English text has no empty right half
        let text_osd = |glyph: &str, t: &str, c: u32| {
            let x = osd_text_x(w, k.width(&ps.t14, t));
            k.icon(&ps.ik16, c, glyph, x, 14.0, 20.0, 20.0);
            k.text(&ps.t14, c, t, x + 32.0, 14.0, w - x - 32.0 - 16.0, 20.0, DT_LEFT);
        };
        match self.osd_kind {
            Osd::Evening(on) => text_osd(GLYPH_MOON, self.t(if on { T::OsdEveningOn } else { T::OsdEveningOff }), f.text),
            // off: the text with a muted icon, so it differs from a strength at a glance
            Osd::Night(None) => {
                let x = osd_text_x(w, k.width(&ps.t14, self.t(T::OsdNightOff)));
                k.icon(&ps.ik16, f.text2, GLYPH_NIGHT, x, 14.0, 20.0, 20.0);
                k.text(&ps.t14, f.text, self.t(T::OsdNightOff), x + 32.0, 14.0, w - x - 32.0 - 16.0, 20.0, DT_LEFT);
            }
            Osd::NightFailed => text_osd(GLYPH_NIGHT, self.t(T::OsdNightFailed), f.error),
            kind => {
                let v = match kind {
                    Osd::One(i) => self.monitors.get(i).and_then(|m| m.brightness),
                    Osd::Night(kv) => kv.map(i32::from),
                    _ => self.main_value(),
                };
                if let Osd::Night(_) = kind {
                    k.icon(&ps.ik16, f.text, GLYPH_NIGHT, 16.0, 14.0, 20.0, 20.0);
                } else if let Osd::One(i) = kind {
                    let layout: Vec<Layout> = self.monitors.iter().map(|m| m.info.layout).collect();
                    layout_map(k, 12.0, 11.0, 34.0, 26.0, &layout, Some(i));
                } else {
                    k.icon(&ps.ik16, f.text, GLYPH_SUN, 16.0, 14.0, 20.0, 20.0);
                }
                let (x0, x1) = (56.0, 160.0);
                k.shape(x0, 22.0, x1 - x0, 4.0, 2.0, f.trace);
                if let Some(v) = v {
                    k.shape(x0, 22.0, (x1 - x0) * v as f32 / 100.0, 4.0, 2.0, f.accent);
                    k.text(&ps.t14, f.text, &self.pct(v), 160.0, 14.0, 44.0, 20.0, DT_RIGHT);
                }
            }
        }
        k.p.outline(Bounds { x: 0, y: 0, w: k.p.w, h: k.p.h }, 1, f.border);
    }

    // --- settings ---

    fn settings_scale(&self) -> f32 {
        self.forced_scale.unwrap_or_else(|| unsafe { GetDpiForWindow(self.settings_window) }.max(96) as f32 / 96.0)
    }

    fn settings_tab(&self, x: f32, y: f32) -> Option<usize> {
        let w = self.settings_width();
        if !(28.0..w - 28.0).contains(&x) {
            return None;
        }
        TABS.iter().position(|&(_, k)| (k..k + 52.0).contains(&y))
    }

    fn settings_width(&self) -> f32 {
        let mut r = RECT::default();
        unsafe { GetClientRect(self.settings_window, &mut r) };
        ((r.right - r.left) as f32 / self.settings_scale()).max(400.0)
    }

    /// The "to" slider in the From tab: x0, x1 (CSS units).
    fn slider_to(&self) -> (f32, f32) {
        let r = self.settings_width() - 28.0 - 16.0;
        (r - 214.0, r - 54.0)
    }

    /// Night light strength slider in the settings: x0, x1 (the value "100%" to its right), like the "to" slider of the From tab.
    fn slider_strength(&self) -> (f32, f32) {
        self.slider_to()
    }

    fn set_strength_from(&mut self, x: f32) {
        let (x0, x1) = self.slider_strength();
        let before = self.night_shown;
        self.change_strength(strength_from_x(x, x0, x1));
        if self.night_shown != before {
            self.redraw_settings();
            self.redraw_panel();
        }
    }

    fn start_recording(&mut self, idx: usize) {
        self.recording = Some(idx);
        self.unregister_hotkeys();
        self.redraw_settings();
    }

    fn stop_recording(&mut self) {
        if self.recording.take().is_some() {
            self.register_hotkeys();
            self.redraw_settings();
        }
    }

    /// Visible height of the settings window in CSS units.
    fn settings_view_h(&self) -> f32 {
        let mut r = RECT::default();
        unsafe { GetClientRect(self.settings_window, &mut r) };
        (r.bottom - r.top) as f32 / self.settings_scale()
    }

    /// Scrolls the settings by `dy` CSS units (kept within the content; 0 only clamps after a resize).
    fn scroll_settings(&mut self, dy: f32) {
        let view_h = self.settings_view_h();
        // minimised (client height 0): keep the position for the restore
        if self.settings_window == 0 || view_h <= 0.0 {
            return;
        }
        let v = settings_scroll_clamp(self.settings_scroll + dy, view_h);
        if v != self.settings_scroll {
            self.settings_scroll = v;
            self.redraw_settings();
        }
    }

    /// A point of the settings content (CSS units) on the screen, for a menu under a field.
    fn settings_point(&self, px: f32, py: f32) -> (i32, i32) {
        let s = self.settings_scale();
        let mut point = POINT { x: (px * s) as i32, y: ((py - self.settings_scroll) * s) as i32 };
        unsafe { ClientToScreen(self.settings_window, &mut point) };
        (point.x, point.y)
    }

    /// Moves the keyboard focus to a settings row (ring shown) and scrolls so the row is whole.
    fn focus_settings_row(&mut self, i: Option<usize>) {
        if i != self.settings_focus {
            self.settings_day = 0;
        }
        self.settings_focus = i;
        self.settings_ring = i.is_some();
        if let Some(i) = i {
            let view_h = self.settings_view_h();
            if view_h > 0.0 {
                self.settings_scroll = settings_scroll_to(self.settings_scroll, TABS[i].1, view_h);
            }
        }
        self.redraw_settings();
    }

    /// Space or Enter on a settings row: the same as a click on its control.
    fn activate_settings_row(&mut self, i: usize, ef: &mut Vec<Effect>) {
        let (kind, yk) = TABS[i];
        let r = self.settings_width() - 28.0 - 16.0;
        let menu = |a: &Self, c: Choice, x: f32| {
            let (bx, by) = a.settings_point(x, yk + 42.0);
            Effect::Menu(c, bx, by)
        };
        match kind {
            Tab::Sk(i) => self.start_recording(i),
            Tab::Wheel => ef.push(menu(self, Choice::Step, r - 88.0)),
            Tab::Evening => self.toggle_evening(),
            Tab::From => {
                let (x0, _) = self.slider_to();
                ef.push(menu(self, Choice::From, x0 - 30.0 - 88.0 - 20.0));
            }
            Tab::Morning => ef.push(menu(self, Choice::Morning, r - 88.0)),
            Tab::DayLevel => {
                let idx = self.day_monitors();
                if let Some(&m) = idx.get(self.settings_day) {
                    ef.push(menu(self, Choice::DayLevel(m), day_field_x(r, idx.len(), self.settings_day)));
                }
            }
            Tab::NightSchedule => ef.push(Effect::OpenNightSettings),
            Tab::NightStrength if self.night_error() => ef.push(Effect::OpenNightSettings),
            Tab::NightStrength => {}
            Tab::Startup => self.toggle_startup(),
            Tab::Language => ef.push(menu(self, Choice::Language, r - LANGUAGE_W)),
        }
    }

    /// Keys in the settings outside recording: Tab and Shift+Tab go through the rows, Up and Down too once a row has the
    /// focus; on a slider row the arrows, Page Up, Page Down, Home and End change the value; Left and Right pick the
    /// monitor of the morning row; Space and Enter work like a click. With no row focused the keys scroll.
    fn settings_nav_key(&mut self, vk: usize, ef: &mut Vec<Effect>) {
        if vk == VK_ESCAPE {
            unsafe { PostMessageW(self.settings_window, WM_CLOSE, 0, 0) };
            return;
        }
        let order: Vec<usize> = (0..TABS.len()).collect();
        if vk == VK_TAB {
            let back = unsafe { GetKeyState(VK_SHIFT) } < 0;
            self.focus_settings_row(next_focus(&order, self.settings_focus, back));
            return;
        }
        let row = self.settings_focus.filter(|_| self.settings_ring);
        if let Some(i) = row {
            let activate = vk == VK_SPACE || vk == VK_RETURN;
            match TABS[i].0 {
                Tab::From if !activate => {
                    let cur = self.settings.evening.target;
                    if let Some(v) = slider_key(vk, cur, 5, 20) {
                        let v = v.clamp(MIN, MAX);
                        if v != cur {
                            self.settings.evening.target = v;
                            self.save_config();
                            self.tick();
                            self.redraw_settings();
                            self.redraw_panel();
                        }
                        return;
                    }
                }
                Tab::NightStrength if !activate && !self.night_error() => {
                    if let Some(cur) = self.night_strength().map(i32::from) {
                        if let Some(v) = slider_key(vk, cur, 1, 10) {
                            if self.wheel_strength(v - cur) {
                                ef.push(Effect::Osd);
                            }
                            self.redraw_settings();
                            return;
                        }
                    }
                }
                Tab::DayLevel if vk == VK_LEFT || vk == VK_RIGHT => {
                    let n = self.day_monitors().len().max(1);
                    self.settings_day = if vk == VK_RIGHT { (self.settings_day + 1) % n } else { (self.settings_day + n - 1) % n };
                    self.redraw_settings();
                    return;
                }
                _ if activate => {
                    self.activate_settings_row(i, ef);
                    return;
                }
                _ => {}
            }
            if vk == VK_DOWN || vk == VK_UP {
                let next = if vk == VK_DOWN { (i + 1).min(TABS.len() - 1) } else { i.saturating_sub(1) };
                self.focus_settings_row(Some(next));
                return;
            }
        }
        let page = (self.settings_view_h() - 52.0).max(52.0);
        match vk {
            VK_DOWN => self.scroll_settings(52.0),
            VK_UP => self.scroll_settings(-52.0),
            VK_NEXT => self.scroll_settings(page),
            VK_PRIOR => self.scroll_settings(-page),
            VK_END => self.scroll_settings(SETTINGS_H),
            VK_HOME => self.scroll_settings(-SETTINGS_H),
            _ => {}
        }
    }

    fn settings_key(&mut self, vk: u32, ef: &mut Vec<Effect>) {
        let Some(idx) = self.recording else {
            self.settings_nav_key(vk as usize, ef);
            return;
        };
        if vk as usize == VK_ESCAPE {
            self.stop_recording();
            return;
        }
        if config::is_modifier(vk) {
            return;
        }
        let down = |k: i32| unsafe { GetKeyState(k) } < 0;
        let mut mods = 0;
        if down(VK_CONTROL) {
            mods |= config::MOD_CONTROL;
        }
        if down(VK_MENU) {
            mods |= config::MOD_ALT;
        }
        if down(VK_SHIFT) {
            mods |= config::MOD_SHIFT;
        }
        if down(VK_LWIN) || down(VK_RWIN) {
            mods |= config::MOD_WIN;
        }
        if mods == 0 {
            return;
        }
        self.settings.hotkeys[idx] = Hotkey::new(mods, vk);
        self.save_config();
        if idx == HK_ONE_UP {
            self.recording = Some(HK_ONE_DOWN);
            self.redraw_settings();
            self.redraw_panel();
            return;
        }
        self.stop_recording();
        self.redraw_panel();
    }

    fn choice_items(&mut self, v: Choice) -> Vec<(String, bool)> {
        let (values, current): (Vec<i32>, i32) = match v {
            Choice::Step => (WHEEL_STEPS.to_vec(), self.settings.step),
            Choice::From => ((36..48).map(|i| i * 30).collect(), self.settings.evening.from_min),
            Choice::Morning => ((10..21).map(|i| i * 30).collect(), self.settings.evening.morning_min),
            Choice::DayLevel(i) => {
                ((0..=20).map(|k| k * 5).collect(), self.monitors.get(i).and_then(|m| morning_target(&self.state, &m.info.id)).unwrap_or(MAX))
            }
            Choice::Language => {
                self.menu = vec![0, 1, 2];
                let current = LANGUAGES.iter().position(|l| *l == self.settings.language).unwrap_or(0);
                return [T::LangAuto, T::LangEn, T::LangSk].iter().enumerate().map(|(i, k)| (self.t(*k).to_string(), i == current)).collect();
            }
        };
        let mut h = values;
        if !h.contains(&current) {
            h.push(current);
            h.sort();
        }
        self.menu = h.clone();
        h.iter().map(|&x| (if matches!(v, Choice::Step | Choice::DayLevel(_)) { self.pct(x) } else { time_text(x) }, x == current)).collect()
    }

    fn choose(&mut self, v: Choice, cmd: usize) {
        let Some(&x) = self.menu.get(cmd.wrapping_sub(1)) else { return };
        match v {
            Choice::Step => self.settings.step = x,
            Choice::From => self.settings.evening.from_min = x,
            Choice::Morning => self.settings.evening.morning_min = x,
            Choice::Language => {
                self.settings.language = LANGUAGES.get(x as usize).unwrap_or(&"auto").to_string();
                self.lang = i18n::resolve(&self.settings.language);
                self.static_layer = None;
                self.canvas = [None, None, None];
                logfile::write(&format!("language: {}", self.settings.language));
            }
            Choice::DayLevel(i) => {
                if let Some(id) = self.monitors.get(i).map(|m| m.info.id.clone()) {
                    set_day_level(&mut self.state, &id, x);
                    // config.json keeps the level by model and position (readable, survives a new device path)
                    let identity = self.monitor_identity();
                    config::set_morning_level(&mut self.settings.morning_levels, &identity, i, x);
                    logfile::write(&format!("day levels in the settings: {}", self.day_levels_text()));
                    self.save_state();
                }
            }
        }
        self.save_config();
        self.tick();
        self.redraw_settings();
        self.redraw_panel();
    }

    fn toggle_startup(&mut self) {
        let new = !self.settings.start_with_windows;
        if self.is_normal() {
            let exe = std::env::current_exe().unwrap_or_default();
            if let Err(e) = shortcut::set_start_with_windows(new, &exe) {
                self.startup_error = Some(self.tf(T::StartupError, &[&e.to_string()]));
                self.redraw_settings();
                return;
            }
        }
        self.startup_error = None;
        self.settings.start_with_windows = new;
        self.start_slide(Slide::Startup, new);
        self.save_config();
        self.redraw_settings();
    }

    fn settings_message(&mut self, msg: u32, wp: WPARAM, lp: LPARAM, ef: &mut Vec<Effect>) -> Option<LRESULT> {
        let s = self.settings_scale();
        // content coordinates: the window may show the settings scrolled
        let oy = self.settings_scroll;
        let (x, y) = ((lp & 0xFFFF) as i16 as f32 / s, ((lp >> 16) & 0xFFFF) as i16 as f32 / s + oy);
        match msg {
            WM_LBUTTONDOWN => {
                if self.recording.is_some() {
                    self.stop_recording();
                }
                let Some(tab) = self.settings_tab(x, y) else { return Some(0) };
                // a click moves the focus to that row and hides the ring (it shows again with the next key)
                if self.settings_focus != Some(tab) {
                    self.settings_day = 0;
                }
                self.settings_focus = Some(tab);
                if std::mem::take(&mut self.settings_ring) {
                    self.redraw_settings();
                }
                let r = self.settings_width() - 28.0 - 16.0;
                let window = self.settings_window;
                let under = |px: f32, py: f32| {
                    let mut point = POINT { x: (px * s) as i32, y: ((py - oy) * s) as i32 };
                    unsafe { ClientToScreen(window, &mut point) };
                    (point.x, point.y)
                };
                let (kind, yk) = TABS[tab];
                match kind {
                    Tab::Sk(i) => self.start_recording(i),
                    Tab::Wheel => {
                        let (bx, by) = under(r - 88.0, yk + 42.0);
                        ef.push(Effect::Menu(Choice::Step, bx, by));
                    }
                    Tab::Evening => self.toggle_evening(),
                    Tab::From => {
                        let (x0, x1) = self.slider_to();
                        if x >= x0 - 12.0 && x <= x1 + 12.0 {
                            self.drag_to = true;
                            ef.push(Effect::Capture(self.settings_window));
                            self.set_to(x);
                        } else if x < x0 - 30.0 {
                            let (bx, by) = under(x0 - 30.0 - 88.0 - 20.0, yk + 42.0);
                            ef.push(Effect::Menu(Choice::From, bx, by));
                        }
                    }
                    Tab::Morning => {
                        let (bx, by) = under(r - 88.0, yk + 42.0);
                        ef.push(Effect::Menu(Choice::Morning, bx, by));
                    }
                    Tab::DayLevel => {
                        let idx = self.day_monitors();
                        let n = idx.len();
                        if let Some(j) = (0..n).find(|&j| (day_field_x(r, n, j)..day_field_x(r, n, j) + FIELD_DAY.0).contains(&x)) {
                            let (bx, by) = under(day_field_x(r, n, j), yk + 42.0);
                            ef.push(Effect::Menu(Choice::DayLevel(idx[j]), bx, by));
                        }
                    }
                    Tab::NightSchedule => ef.push(Effect::OpenNightSettings),
                    Tab::NightStrength if self.night_error() => ef.push(Effect::OpenNightSettings),
                    Tab::NightStrength => {
                        let (x0, x1) = self.slider_strength();
                        if x >= x0 - 12.0 && x <= x1 + 12.0 {
                            self.strength_dragging = true;
                            ef.push(Effect::Capture(self.settings_window));
                            self.set_strength_from(x);
                        }
                    }
                    Tab::Startup => self.toggle_startup(),
                    Tab::Language => {
                        let (bx, by) = under(r - LANGUAGE_W, yk + 42.0);
                        ef.push(Effect::Menu(Choice::Language, bx, by));
                    }
                }
                Some(0)
            }
            WM_MOUSEMOVE => {
                if self.drag_to {
                    self.set_to(x);
                } else if self.strength_dragging {
                    self.set_strength_from(x);
                } else {
                    let h = self.settings_tab(x, y);
                    if h != self.settings_hover {
                        self.settings_hover = h;
                        self.redraw_settings();
                    }
                }
                Some(0)
            }
            WM_LBUTTONUP => {
                if self.drag_to {
                    self.drag_to = false;
                    ef.push(Effect::Release);
                    self.save_config();
                    self.tick();
                    self.redraw_panel();
                }
                if self.strength_dragging {
                    self.set_strength_from(x);
                    self.strength_dragging = false;
                    ef.push(Effect::Release);
                    if self.end_strength_drag(true) {
                        ef.push(Effect::Osd);
                    }
                }
                Some(0)
            }
            WM_CAPTURECHANGED => {
                if self.drag_to && lp != self.settings_window {
                    self.drag_to = false;
                    self.save_config();
                }
                if self.strength_dragging && lp != self.settings_window {
                    self.strength_dragging = false;
                    self.end_strength_drag(false);
                }
                Some(0)
            }
            WM_KEYDOWN => {
                self.settings_key(wp as u32, ef);
                Some(0)
            }
            WM_CHAR => Some(0),
            WM_SYSKEYDOWN | WM_SYSCHAR | WM_SYSKEYUP => {
                let take = settings_sys_key(msg, self.recording.is_some(), self.sys_taken);
                if msg == WM_SYSKEYDOWN {
                    self.sys_taken = take;
                    if take {
                        self.settings_key(wp as u32, ef);
                    }
                }
                take.then_some(0)
            }
            WM_MOUSEWHEEL => {
                let d = ((wp >> 16) & 0xFFFF) as i16 as f32;
                self.scroll_settings(-d / 120.0 * 52.0);
                Some(0)
            }
            WM_SIZE => {
                self.scroll_settings(0.0);
                None
            }
            WM_ACTIVATE => {
                if wp & 0xFFFF == WA_INACTIVE {
                    self.stop_recording();
                }
                None
            }
            WM_DPICHANGED => {
                let r = unsafe { *(lp as *const RECT) };
                self.canvas[1] = None;
                ef.push(Effect::MoveSettings(r));
                Some(0)
            }
            WM_CLOSE => {
                self.stop_recording();
                None
            }
            WM_DESTROY => {
                self.settings_window = 0;
                self.settings_scroll = 0.0;
                self.settings_focus = None;
                self.settings_ring = false;
                self.settings_day = 0;
                self.sys_taken = false;
                self.canvas[1] = None;
                self.recording = None;
                self.register_hotkeys();
                self.schedule_trim();
                Some(0)
            }
            _ => None,
        }
    }

    fn set_to(&mut self, x: f32) {
        let (x0, x1) = self.slider_to();
        let v = ((value_from_x(x, x0, x1) as f32 / 5.0).round() as i32 * 5).clamp(MIN, MAX);
        if v != self.settings.evening.target {
            self.settings.evening.target = v;
            self.redraw_settings();
            self.redraw_panel();
        }
    }

    fn draw_settings(&self, k: &K, w: f32) {
        let f = k.f;
        let ps = k.ps;
        let view_h = k.p.h as f32 / k.s;
        k.fill(0.0, k.oy, w, view_h, f.window);
        k.text(&ps.h28, f.text, self.t(T::SettingsTitle), 28.0, 8.0, 400.0, 36.0, DT_LEFT);
        if let Some(e) = self.save_error.borrow().as_deref() {
            k.text(&ps.t12, f.error, e, 220.0, 8.0, w - 248.0, 36.0, DT_RIGHT);
        }
        k.text(&ps.t14b, f.text, self.t(T::TabHotkeys), 28.0, Y_HEADINGS[0], 400.0, 20.0, DT_LEFT);
        k.text(&ps.t14b, f.text, self.t(T::TabEvening), 28.0, Y_HEADINGS[1], 400.0, 20.0, DT_LEFT);
        k.text(&ps.t14b, f.text, self.t(T::TabStartup), 28.0, Y_HEADINGS[2], 400.0, 20.0, DT_LEFT);
        let kw = w - 56.0;
        let r = 28.0 + kw - 16.0;
        let hk = &self.settings.hotkeys;
        let taken = |i: usize| self.is_normal() && !self.hotkeys_ok[i] && self.recording.is_none();
        let hotkey_error = |b: bool| b.then(|| self.t(T::HotkeyTaken).to_string());
        for (i, &(kind, y)) in TABS.iter().enumerate() {
            let (ik, title, under, error): (&str, &str, String, Option<String>) = match kind {
                Tab::Sk(HK_ALL_UP) => (GLYPH_SUN, self.t(T::HkAllBrighter), String::new(), hotkey_error(taken(HK_ALL_UP))),
                Tab::Sk(HK_ALL_DOWN) => (GLYPH_SUN_SMALL, self.t(T::HkAllDarker), String::new(), hotkey_error(taken(HK_ALL_DOWN))),
                Tab::Sk(HK_ONE_UP) => ("\u{E7F4}", self.t(T::HkOne), self.t(T::HkOneSub).into(), hotkey_error(taken(HK_ONE_UP) || taken(HK_ONE_DOWN))),
                Tab::Sk(HK_EVENING) => (GLYPH_MOON, self.t(T::HkEvening), String::new(), hotkey_error(taken(HK_EVENING))),
                Tab::Sk(_) => (GLYPH_NIGHT, self.t(T::HkNight), String::new(), hotkey_error(taken(HK_NIGHT))),
                Tab::Wheel => ("\u{E962}", self.t(T::WheelRow), self.t(T::WheelSub).into(), None),
                Tab::Evening => (GLYPH_MOON, self.t(T::EveningRow), self.tf(T::EveningSub, &[&self.settings.evening.fade_min.to_string()]), None),
                Tab::From => ("\u{E823}", self.t(T::From), String::new(), None),
                Tab::Morning => (GLYPH_SUN, self.t(T::MorningRow), String::new(), None),
                Tab::DayLevel => (GLYPH_SUN_SMALL, self.t(T::MorningLevels), self.t(T::MorningLevelsSub).into(), None),
                Tab::NightSchedule => (
                    GLYPH_NIGHT,
                    self.t(T::NightScheduleRow),
                    match &self.night_status {
                        Ok(s) => self.t(if s.schedule { T::NightScheduleOn } else { T::NightScheduleOff }).into(),
                        Err(_) => String::new(),
                    },
                    self.night_error().then(|| self.t(T::NightCantControl).to_string()),
                ),
                Tab::NightStrength => (
                    GLYPH_NIGHT,
                    self.t(T::NightStrengthRow),
                    self.t(if self.night_on() || self.night_error() { T::NightStrengthSub } else { T::NightStrengthSubOff }).into(),
                    self.night_error().then(|| self.t(T::NightCantControl).to_string()),
                ),
                Tab::Startup => ("\u{E7E8}", self.t(T::StartWithWindows), self.t(T::StartWithWindowsSub).into(), self.startup_error.clone()),
                Tab::Language => ("\u{E774}", self.t(T::LanguageRow), String::new(), None),
            };
            let is_recording = match kind {
                Tab::Sk(HK_ONE_UP) => matches!(self.recording, Some(HK_ONE_UP) | Some(HK_ONE_DOWN)),
                Tab::Sk(s) => self.recording == Some(s),
                _ => false,
            };
            let background = if self.settings_hover == Some(i) && !is_recording { mix(f.tab, f.text, 0.025) } else { f.tab };
            k.shape(28.0, y, kw, 52.0, 4.0, if is_recording { f.accent } else { f.tab_border });
            k.shape(29.0, y + 1.0, kw - 2.0, 50.0, 3.0, background);
            k.icon(&ps.ik16, f.text, ik, 44.0, y, 20.0, 52.0);
            let subtitle = error.clone().map(|c| (c, f.error)).or_else(|| (!under.is_empty()).then(|| (under.clone(), f.text2)));
            match subtitle {
                Some((t, c)) => {
                    k.text(&ps.t14, f.text, title, 78.0, y + 8.0, 380.0, 20.0, DT_LEFT);
                    k.text(&ps.t12, c, &t, 78.0, y + 28.0, 420.0, 16.0, DT_LEFT);
                }
                None => k.text(&ps.t14, f.text, title, 78.0, y, 380.0, 52.0, DT_LEFT),
            }
            let cy = y + 26.0;
            match kind {
                Tab::Sk(_) if is_recording => {
                    let t = self.t(if self.recording == Some(HK_ONE_DOWN) { T::RecordDarker } else { T::RecordNew });
                    k.text(&ps.t14, f.accent, t, r - 300.0, cy - 10.0, 300.0, 20.0, DT_RIGHT);
                }
                Tab::Sk(s) if s != HK_ONE_UP => {
                    let c = hk[s].parts();
                    let width = keys_width(k, &c, true);
                    keys(k, &c, r - width, cy, true, f.tab);
                }
                Tab::Sk(_) => {
                    let h = hk[HK_ONE_UP].parts();
                    let d = if hk[HK_ONE_DOWN].mods == hk[HK_ONE_UP].mods {
                        vec![hk[HK_ONE_DOWN].parts().pop().unwrap_or_default()]
                    } else {
                        hk[HK_ONE_DOWN].parts()
                    };
                    let sd = keys_width(k, &d, true);
                    let sh = keys_width(k, &h, true);
                    let x = r - sd - 20.0 - sh;
                    keys(k, &h, x, cy, true, f.tab);
                    k.text(&ps.t14, mix(f.text, f.tab, 0.4), "/", r - sd - 20.0, cy - 10.0, 20.0, 20.0, DT_CENTER);
                    keys(k, &d, r - sd, cy, true, f.tab);
                }
                Tab::Wheel => field(k, r - 88.0, cy, &self.pct(self.settings.step)),
                Tab::Language => {
                    let i = LANGUAGES.iter().position(|l| *l == self.settings.language).unwrap_or(0);
                    field_width(k, r - LANGUAGE_W, cy, LANGUAGE_W, self.t([T::LangAuto, T::LangEn, T::LangSk][i]));
                }
                Tab::Evening | Tab::Startup => {
                    let on = if kind == Tab::Evening { self.settings.evening.enabled } else { self.settings.start_with_windows };
                    k.text(&ps.t14, f.text, self.t(if on { T::On } else { T::Off }), r - 40.0 - 18.0 - 100.0, cy - 10.0, 100.0, 20.0, DT_RIGHT);
                    let which = if kind == Tab::Evening { Slide::Evening } else { Slide::Startup };
                    switch_at(k, r - 40.0, cy - 10.0, self.switch_pos(which, on));
                }
                Tab::NightSchedule => button(k, r, cy, self.t(T::NightOpenSettings)),
                Tab::NightStrength if self.night_error() => button(k, r, cy, self.t(T::NightOpenSettings)),
                Tab::NightStrength => {
                    let (x0, x1) = self.slider_strength();
                    let v = self.night_strength().unwrap_or(0) as i32;
                    k.text(&ps.t14, self.strength_value_colour(f), &self.pct(v), r - 40.0, cy - 10.0, 40.0, 20.0, DT_RIGHT);
                    self.strength_slider(k, x0, x1, cy, v as u8, self.strength_dragging);
                }
                Tab::From => {
                    let (x0, x1) = self.slider_to();
                    k.text(&ps.t14, f.text, &self.pct(self.settings.evening.target), r - 40.0, cy - 10.0, 40.0, 20.0, DT_RIGHT);
                    self.slider(k, x0, x1, cy, Some(self.settings.evening.target), false, self.drag_to);
                    let wn = k.width(&ps.t14, self.t(T::To));
                    k.text(&ps.t14, f.text2, self.t(T::To), x0 - 14.0 - wn, cy - 10.0, wn + 2.0, 20.0, DT_LEFT);
                    field(k, x0 - 14.0 - wn - 20.0 - 88.0, cy, &time_text(self.settings.evening.from_min));
                }
                Tab::Morning => field(k, r - 88.0, cy, &time_text(self.settings.evening.morning_min)),
                Tab::DayLevel => {
                    let idx = self.day_monitors();
                    let n = idx.len();
                    for (j, m) in idx.iter().map(|&i| &self.monitors[i]).enumerate() {
                        let v = morning_target(&self.state, &m.info.id).map(|v| self.pct(v)).unwrap_or_else(|| "?".into());
                        field_width(k, day_field_x(r, n, j), cy, FIELD_DAY.0, &format!("{} {v}", self.label(m)));
                    }
                    // with the keyboard on this row, Left and Right pick the field that Enter opens
                    if self.settings_ring && self.settings_focus == Some(i) && n > 1 {
                        let x = day_field_x(r, n, self.settings_day.min(n - 1));
                        k.ring((x - 3.0, cy - 19.0, FIELD_DAY.0 + 6.0, 38.0, 6.0), f.accent);
                    }
                }
            }
            if self.settings_ring && self.settings_focus == Some(i) {
                k.ring((26.0, y - 2.0, kw + 4.0, 56.0, 6.0), f.accent);
            }
        }
        // a window lower than the settings scrolls (wheel, arrows, Page Up and Down): a thin bar on the right shows where
        if let Some((y0, h)) = scroll_thumb(k.oy, view_h) {
            k.shape(w - 8.0, k.oy + y0, 4.0, h, 2.0, mix(f.window, f.text, 0.35));
        }
    }

    // --- messages ---

    /// WM_PAINT: window_proc calls BeginPaint and EndPaint outside the borrowed App (BeginPaint sends WM_NCPAINT
    /// and WM_ERASEBKGND synchronously).
    fn draw(&mut self, h: HWND, dc: HDC, area: RECT) {
        if let Some((kind, s)) = self.kind_scale(h) {
            self.draw_into(h, dc, kind, s, Some(area));
        }
    }

    /// Canvas index and scale of one of the drawn windows.
    fn kind_scale(&self, h: HWND) -> Option<(usize, f32)> {
        if h == self.panel {
            Some((0, self.panel_scale))
        } else if h == self.settings_window {
            Some((1, self.settings_scale()))
        } else if h == self.osd {
            Some((2, self.osd_scale))
        } else {
            None
        }
    }

    /// Draws only the area `area` (rcPaint; None = the whole window). Panel: the static layer is copied and the sliders
    /// and percentages are drawn over it; only the changed area goes to the screen (`dc` 0 = only to the canvas).
    fn draw_into(&mut self, h: HWND, dc: HDC, kind: usize, s: f32, area: Option<RECT>) {
        let mut rc = RECT::default();
        unsafe { GetClientRect(h, &mut rc) };
        let (w, hh) = ((rc.right - rc.left).max(1), (rc.bottom - rc.top).max(1));
        if self.canvas[kind].as_ref().is_none_or(|p| p.w != w || p.h != hh) {
            self.canvas[kind] = Canvas::new(w, hh);
        }
        let ip = self.fonts(s);
        let whole = Bounds { x: 0, y: 0, w, h: hh };
        let clip = area
            .map(|r| {
                let (x0, y0, x1, y1) = (r.left.max(0), r.top.max(0), r.right.min(w), r.bottom.min(hh));
                Bounds { x: x0, y: y0, w: x1 - x0, h: y1 - y0 }
            })
            .filter(|o| o.w > 0 && o.h > 0)
            .unwrap_or(whole);
        if kind == 0 {
            let key = self.static_key(s, w, hh);
            if self.static_layer.as_ref().is_none_or(|(k, _)| *k != key) {
                self.static_layer = Canvas::new(w, hh).map(|p| (key, p));
                if let Some((_, st)) = &self.static_layer {
                    self.draw_panel_static(&K { p: st, s, f: self.f, ps: &self.fonts[ip].1, oy: 0.0 });
                }
            }
        }
        let Some(p) = self.canvas[kind].as_ref() else { return };
        p.set_clip(Some(clip));
        let k = K { p, s, f: self.f, ps: &self.fonts[ip].1, oy: if kind == 1 { self.settings_scroll } else { 0.0 } };
        match kind {
            0 => {
                match &self.static_layer {
                    Some((_, st)) => p.copy_from(st, clip),
                    None => self.draw_panel_static(&k),
                }
                self.draw_panel_dynamic(&k);
                if let Some(e) = self.focus.filter(|_| self.focus_ring) {
                    k.ring(panel_ring(self.monitors.len(), e), self.f.accent);
                }
            }
            1 => self.draw_settings(&k, w as f32 / s),
            _ => self.draw_osd(&k),
        }
        p.set_clip(None);
        if dc != 0 {
            unsafe { BitBlt(dc, clip.x, clip.y, clip.w, clip.h, p.dc, clip.x, clip.y, SRCCOPY) };
        }
    }

    fn refresh_theme(&mut self, ef: &mut Vec<Effect>) {
        let dark = self.dark_choice.unwrap_or_else(|| !light_theme());
        self.f = night_light(dark);
        if self.is_normal() {
            let new = draw::create_icon(&draw::tray_pixels(tray_icon_size(), light_taskbar()), tray_icon_size());
            if new != 0 {
                let old_one = std::mem::replace(&mut self.tray_icon, new);
                let mut d = self.nid();
                d.uFlags = NIF_ICON;
                d.hIcon = new;
                if self.tray {
                    unsafe { Shell_NotifyIconW(NIM_MODIFY, &mut d) };
                }
                if old_one != 0 {
                    unsafe { DestroyIcon(old_one) };
                }
            }
        }
        self.static_layer = None;
        for h in [self.panel, self.osd, self.settings_window] {
            if h != 0 {
                ef.push(Effect::Frame(h, dark, self.f.border));
                unsafe { InvalidateRect(h, null(), 0) };
            }
        }
    }

    fn message(&mut self, h: HWND, msg: u32, wp: WPARAM, lp: LPARAM, ef: &mut Vec<Effect>) -> Option<LRESULT> {
        match msg {
            WM_PRINTCLIENT => {
                let (kind, s) = if h == self.panel {
                    (0, self.panel_scale)
                } else if h == self.settings_window {
                    (1, self.settings_scale())
                } else {
                    (2, self.osd_scale)
                };
                self.draw_into(h, wp as HDC, kind, s, None);
                return Some(0);
            }
            WM_ERASEBKGND => return Some(1),
            WM_DIM_READ | WM_DIM_WRITTEN | WM_DIM_ERROR => {
                self.on_reply(msg, wp, lp);
                return Some(0);
            }
            WM_DIM_NIGHT => {
                if wp == 0 {
                    // Windows, the Settings app or dimlark itself changed Night light: show what the registry says now
                    self.refresh_night(false);
                } else {
                    logfile::write(&night_light::watch_error_text(wp, lp));
                }
                return Some(0);
            }
            _ => {}
        }
        if h == self.panel {
            return self.panel_message(msg, wp, lp, ef);
        }
        if h == self.settings_window && h != 0 {
            return self.settings_message(msg, wp, lp, ef);
        }
        if h == self.osd {
            return match msg {
                WM_MOUSEACTIVATE => Some(MA_NOACTIVATE),
                WM_DPICHANGED => Some(0),
                _ => None,
            };
        }
        if h != self.main_part {
            return None;
        }
        match msg {
            WM_TRAY => {
                match lp as u32 {
                    WM_LBUTTONUP => {
                        if !self.saw_motion && !self.hook_permanent {
                            // the taskbar does not send mouse moves over the icon: the hook must run all the time
                            self.hook_permanent = true;
                            self.refresh_tray_rect();
                            self.hook_on();
                        }
                        // a visible panel hides, otherwise it shows and comes to the front; not right after closing by focus loss (the same click)
                        let is_visible = self.panel != 0 && unsafe { IsWindowVisible(self.panel) } != 0;
                        match self.switch.click(is_visible, now_ms()) {
                            IconClick::Hide => ef.push(Effect::HidePanel),
                            IconClick::Show => ef.push(Effect::ShowPanel),
                            IconClick::Nothing => {}
                        }
                    }
                    WM_RBUTTONUP => ef.push(Effect::TrayMenu),
                    WM_MOUSEMOVE => {
                        self.saw_motion = true;
                        let t = now_ms();
                        // a hook that Windows silently removed (LowLevelHooksTimeout exceeded) reports nothing: install again
                        if hook_is_dead(self.hook != 0, HOOK_EVENT.load(Ordering::Relaxed), t) {
                            self.hook_off();
                        }
                        // the rectangle and the tip are calls into Explorer: at most once per 500 ms
                        if t.saturating_sub(self.tip_ms) >= 500 {
                            self.tip_ms = t;
                            self.refresh_tray_rect();
                            self.refresh_tip();
                        }
                        self.hook_on();
                    }
                    _ => {}
                }
                Some(0)
            }
            WM_DIM_WHEEL => {
                let steps = self.wheel.add(lp as i32, wp as u32 == WM_MOUSEHWHEEL);
                if steps != 0 {
                    self.step_all(steps * self.settings.step);
                    self.osd_kind = Osd::All;
                    ef.push(Effect::Osd);
                }
                Some(0)
            }
            WM_DIM_HOOK_GONE => {
                if !self.hook_permanent {
                    self.hook_off();
                }
                Some(0)
            }
            WM_DIM_SHOW => {
                ef.push(Effect::ShowPanel);
                Some(0)
            }
            WM_HOTKEY => {
                self.on_hotkey(wp, ef);
                Some(0)
            }
            WM_TIMER => {
                match wp {
                    T_PLAN => self.tick(),
                    T_OSD => {
                        unsafe { KillTimer(self.main_part, T_OSD) };
                        ef.push(Effect::HideOsd);
                    }
                    T_RETRY => {
                        unsafe { KillTimer(self.main_part, T_RETRY) };
                        self.retry_writes();
                    }
                    T_DRAW => self.finish_draw(),
                    T_NIGHT => self.on_night_timer(ef),
                    T_ANIM => self.on_slide_timer(),
                    T_NIGHT_CLEAR => self.on_night_clear_timer(ef),
                    T_TRIM => {
                        unsafe { KillTimer(self.main_part, T_TRIM) };
                        let open = unsafe { IsWindowVisible(self.panel) != 0 || IsWindowVisible(self.osd) != 0 } || self.settings_window != 0;
                        if !open && self.is_normal() {
                            self.fonts.clear();
                            trim_memory();
                        }
                    }
                    T_MONITORS => {
                        unsafe { KillTimer(self.main_part, T_MONITORS) };
                        if self.dragging.is_some() {
                            ef.push(Effect::Release);
                        }
                        let count = self.monitors.len();
                        // new rectangles from Windows: rows, names and layout icons are rebuilt and redrawn
                        self.load_monitors();
                        self.refresh_tray_rect();
                        if self.panel_shown && self.monitors.len() != count {
                            // a monitor was plugged in or out while the panel is open: new height and position
                            ef.push(Effect::ShowPanel);
                        }
                    }
                    T_SNAPSHOT => {
                        unsafe { KillTimer(self.main_part, T_SNAPSHOT) };
                        ef.push(Effect::Snapshot);
                        ef.push(Effect::End);
                    }
                    _ => {}
                }
                Some(0)
            }
            WM_DISPLAYCHANGE => {
                unsafe { SetTimer(self.main_part, T_MONITORS, 1500, null()) };
                Some(0)
            }
            WM_POWERBROADCAST => {
                if wp == PBT_APMRESUMEAUTOMATIC || wp == PBT_APMRESUMESUSPEND {
                    // after wake-up monitors do not listen to DDC for a while: load again in 4 s, then the evening plan
                    unsafe { SetTimer(self.main_part, T_MONITORS, 4000, null()) };
                }
                Some(1)
            }
            WM_SETTINGCHANGE => {
                if lp != 0 {
                    // text char by char up to the zero (at most 64), nothing is read past the end of the string
                    let mut t = Vec::new();
                    for i in 0..64 {
                        let c = unsafe { *(lp as *const u16).add(i) };
                        if c == 0 {
                            break;
                        }
                        t.push(c);
                    }
                    if String::from_utf16_lossy(&t) == "ImmersiveColorSet" {
                        self.refresh_theme(ef);
                    }
                }
                None
            }
            WM_ENDSESSION => {
                if wp != 0 {
                    // sign-out or Windows shutdown (the process may end without WM_CLOSE): a strength still waiting is
                    // written and the live preview flag cleared, like on exit
                    self.dragging = self.dragging.filter(|&p| p != Element::Strength);
                    self.strength_dragging = false;
                    self.flush_night();
                    self.save_state();
                }
                Some(0)
            }
            WM_WTSSESSION_CHANGE => {
                // unlock: Night light may have changed while the PC was locked (its schedule); read it again
                if wp == WTS_SESSION_UNLOCK {
                    self.refresh_night(false);
                }
                Some(0)
            }
            // taskkill without /F or another program: exit as from the menu (releases the hook, hotkeys, icon and monitors)
            WM_CLOSE => {
                ef.push(Effect::End);
                Some(0)
            }
            _ if msg == self.msg_tray && msg != 0 => {
                self.tray = false;
                self.add_tray_icon();
                Some(0)
            }
            _ => None,
        }
    }
}

fn tray_icon_size() -> i32 {
    ((16 * unsafe { GetDpiForSystem() }.max(96)) as f32 / 96.0).round() as i32
}

#[link(name = "user32")]
extern "system" {
    fn DestroyIcon(h: HICON) -> BOOL;
    fn SystemParametersInfoW(action: u32, param: u32, value: *mut std::ffi::c_void, ini: u32) -> BOOL;
}

/// Layout map: the Windows layout of the monitors (`monitors::layout_icon` of the `rcMonitor` rectangles, the same
/// code for real and demo monitors), the selected one filled with the accent.
fn layout_map(k: &K, x: f32, y: f32, w: f32, h: f32, m: &[Layout], sel: Option<usize>) {
    for (i, (rx, ry, rw, rh)) in monitors::layout_icon(m, w - 2.0, h - 2.0, 0.9).into_iter().enumerate() {
        let (rx, ry) = (x + 1.0 + rx, y + 1.0 + ry);
        if Some(i) == sel {
            k.shape(rx, ry, rw, rh, 1.6, k.f.accent);
        } else {
            k.outline(rx, ry, rw, rh, 1.6, k.f.text3);
        }
    }
}

/// A switch with its knob at `p` (0 off, 1 on): in between the knob slides and the track fills with the accent.
fn switch_at(k: &K, x: f32, y: f32, p: f32) {
    if p >= 1.0 {
        k.shape(x, y, 40.0, 20.0, 10.0, k.f.accent);
        k.circle(x + 30.0, y + 10.0, 6.0, k.f.on_accent);
    } else if p <= 0.0 {
        k.outline(x, y, 40.0, 20.0, 10.0, k.f.off);
        k.circle(x + 10.0, y + 10.0, 6.0, k.f.off);
    } else {
        k.shape(x, y, 40.0, 20.0, 10.0, mix(k.f.surface, k.f.accent, p));
        k.outline(x, y, 40.0, 20.0, 10.0, mix(k.f.off, k.f.accent, p));
        k.circle(x + 10.0 + 20.0 * p, y + 10.0, 6.0, mix(k.f.off, k.f.on_accent, p));
    }
}

/// Button (height 32) that ends at `r`, as wide as its text.
fn button(k: &K, r: f32, cy: f32, t: &str) {
    let f = k.f;
    let w = k.width(&k.ps.t14, t) + 32.0;
    let (x, y) = (r - w, cy - 16.0);
    k.shape(x, y, w, 32.0, 4.0, f.field_bottom);
    k.shape(x, y, w, 31.0, 4.0, f.field_border);
    k.shape(x + 1.0, y + 1.0, w - 2.0, 29.0, 3.0, f.field);
    k.text(&k.ps.t14, f.text, t, x, y, w, 31.0, DT_CENTER);
}

/// Drop-down field (88 x 32) with a value and an arrow.
fn field(k: &K, x: f32, cy: f32, t: &str) {
    field_width(k, x, cy, 88.0, t);
}

/// Drop-down field of width `w` (x 32) with a value and an arrow.
fn field_width(k: &K, x: f32, cy: f32, w: f32, t: &str) {
    let f = k.f;
    let y = cy - 16.0;
    k.shape(x, y, w, 32.0, 4.0, f.field_bottom);
    k.shape(x, y, w, 31.0, 4.0, f.field_border);
    k.shape(x + 1.0, y + 1.0, w - 2.0, 29.0, 3.0, f.field);
    k.text(&k.ps.t14, f.text, t, x + 11.0, y, w - 28.0, 32.0, DT_LEFT | DT_END_ELLIPSIS);
    k.icon(&k.ps.ik12, f.text2, GLYPH_ARROW, x + w - 30.0, y, 20.0, 32.0);
}

fn key_size(large: bool) -> (f32, f32, f32) {
    // height, horizontal text padding, gap between items
    if large {
        (23.0, 7.0, 4.0)
    } else {
        (19.0, 5.0, 6.0)
    }
}

fn keys_width(k: &K, parts: &[String], large: bool) -> f32 {
    let (_, pad, gap) = key_size(large);
    let font_ref = if large { &k.ps.t12 } else { &k.ps.t11 };
    let plus = k.width(font_ref, "+");
    parts.iter().enumerate().map(|(i, c)| k.width(font_ref, c) + 2.0 * pad + 2.0 + if i > 0 { plus + 2.0 * gap } else { 0.0 }).sum()
}

/// Keycaps "Ctrl + Alt + PgUp"; returns x after the last one (with a gap).
fn keys(k: &K, parts: &[String], x: f32, cy: f32, large: bool, under: u32) -> f32 {
    let f = k.f;
    let (h, pad, gap) = key_size(large);
    let font_ref = if large { &k.ps.t12 } else { &k.ps.t11 };
    let plus = k.width(font_ref, "+");
    let mut x = x;
    for (i, c) in parts.iter().enumerate() {
        if i > 0 {
            x += gap;
            k.text(font_ref, mix(f.text, under, 0.4), "+", x, cy - h / 2.0, plus, h, DT_CENTER);
            x += plus + gap;
        }
        let w = k.width(font_ref, c) + 2.0 * pad + 2.0;
        let y = cy - h / 2.0;
        k.shape(x, y, w, h, 4.0, f.key_border);
        k.shape(x + 1.0, y + 1.0, w - 2.0, h - 3.0, 3.0, f.key);
        k.text(font_ref, f.text, c, x, y, w, h - 1.0, DT_CENTER);
        x += w;
    }
    x + gap
}

/// Full order of a reply from its low 32 bits: the nearest order not newer than `current` (a reply is never newer
/// than the last request), so a reply sent just before the low bits wrapped around stays old, not newest.
fn expand_order(current: u64, low: u64) -> u64 {
    let c = (current & !0xFFFF_FFFF) | (low & 0xFFFF_FFFF);
    if c > current {
        c.saturating_sub(1 << 32)
    } else {
        c
    }
}

fn set_frame(h: HWND, dark: bool, border: u32) {
    let v: BOOL = dark as BOOL;
    let corner = DWMWCP_ROUND;
    let color = draw::cref(border);
    unsafe {
        DwmSetWindowAttribute(h, DWMWA_USE_IMMERSIVE_DARK_MODE, &v as *const BOOL as *const _, 4);
        DwmSetWindowAttribute(h, DWMWA_WINDOW_CORNER_PREFERENCE, &corner as *const u32 as *const _, 4);
        DwmSetWindowAttribute(h, DWMWA_BORDER_COLOR, &color as *const u32 as *const _, 4);
    }
}

/// Snapshot of the whole window (with its frame) via PrintWindow into a BMP.
fn take_snapshot(h: HWND, path: &std::path::Path) -> Result<String, String> {
    unsafe {
        let mut rc = RECT::default();
        GetWindowRect(h, &mut rc);
        let (w, hh) = (rc.right - rc.left, rc.bottom - rc.top);
        let p = Canvas::new(w, hh).ok_or("canvas")?;
        if PrintWindow(h, p.dc, PW_RENDERFULLCONTENT) == 0 {
            return Err("PrintWindow failed".into());
        }
        // PrintWindow returns what the compositor has, and a window taller than the screen may not be composed yet
        // (the settings once had a white bottom). The client area is therefore drawn here again, synchronously from
        // the app state, over the captured frame: the picture no longer depends on timing.
        let mut origin = POINT::default();
        ClientToScreen(h, &mut origin);
        let (dx, dy) = (origin.x - rc.left, origin.y - rc.top);
        let drawn = with_app(|a| {
            let (kind, s) = a.kind_scale(h)?;
            a.draw_into(h, 0, kind, s, None);
            let c = a.canvas[kind].as_ref()?;
            Some(BitBlt(p.dc, dx, dy, c.w, c.h, c.dc, 0, 0, SRCCOPY) != 0)
        })
        .flatten();
        if drawn != Some(true) {
            return Err("client area not drawn".into());
        }
        draw::save_bmp(path, &p.snapshot(), w, hh).map_err(|e| e.to_string())?;
        Ok(format!("{w} x {hh} px"))
    }
}

unsafe extern "system" fn window_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_PAINT {
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        let dc = BeginPaint(h, &mut ps);
        with_app(|a| a.draw(h, dc, ps.rcPaint));
        EndPaint(h, &ps);
        return 0;
    }
    let mut ef: Vec<Effect> = Vec::new();
    let borrowed = APP.with(|a| a.try_borrow_mut().is_err());
    if borrowed {
        REJECTED.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut v) = REJECTED_MESSAGES.lock() {
            if v.len() < 8 {
                v.push(msg);
            }
        }
    }
    let r = with_app(|a| a.message(h, msg, wp, lp, &mut ef)).flatten();
    for e in ef {
        run_effects(e);
    }
    match r {
        Some(v) => v,
        None => DefWindowProcW(h, msg, wp, lp),
    }
}

fn run_effects(e: Effect) {
    unsafe {
        match e {
            Effect::ShowPanel => {
                if let Some((h, x, y, w, hh)) = with_app(|a| {
                    a.panel_shown = true;
                    a.refresh_night(true);
                    a.prepare_panel()
                }) {
                    let is_normal = with_app(|a| a.is_normal()).unwrap_or(false);
                    if is_normal {
                        SetWindowPos(h, HWND_TOPMOST, x, y, w, hh, SWP_SHOWWINDOW);
                        SetForegroundWindow(h);
                    } else {
                        SetWindowPos(h, 0, x, y, w, hh, SWP_SHOWWINDOW | SWP_NOACTIVATE | SWP_NOZORDER);
                    }
                }
            }
            Effect::HidePanel => {
                if let Some((h, was_dragging)) = with_app(|a| {
                    let drag_values = a.dragging.take();
                    if drag_values == Some(Element::Strength) {
                        a.end_strength_drag(false);
                    }
                    let was_dragging = drag_values.is_some();
                    a.hover = None;
                    a.focus = None;
                    a.focus_ring = false;
                    a.panel_shown = false;
                    (a.panel, was_dragging)
                }) {
                    // the panel hid during a drag (deactivation): the mouse capture must not stay with a hidden window
                    if was_dragging {
                        ReleaseCapture();
                    }
                    ShowWindow(h, SW_HIDE);
                    with_app(|a| {
                        a.canvas[0] = None;
                        a.static_layer = None;
                        a.schedule_trim();
                    });
                }
            }
            Effect::Capture(h) => {
                SetCapture(h);
            }
            Effect::Release => {
                ReleaseCapture();
            }
            Effect::HideOsd => {
                if let Some(h) = with_app(|a| a.osd) {
                    ShowWindow(h, SW_HIDE);
                    with_app(|a| {
                        a.canvas[2] = None;
                        a.schedule_trim();
                    });
                }
            }
            Effect::Frame(h, dark, border) => set_frame(h, dark, border),
            Effect::OpenNightSettings => {
                // never from a snapshot (it only takes a picture); the demo may open it, it only shows the page
                if with_app(|a| matches!(a.mode, Mode::Snapshot { .. })).unwrap_or(true) {
                    return;
                }
                let r = ShellExecuteW(0, ws("open").as_ptr(), ws(night_light::SETTINGS_URI).as_ptr(), null(), null(), SW_SHOWNORMAL);
                // ShellExecuteW returns a value above 32 on success
                logfile::write(&if r > 32 {
                    format!("Windows settings opened ({})", night_light::SETTINGS_URI)
                } else {
                    format!("Windows settings could not be opened ({}, error {r})", night_light::SETTINGS_URI)
                });
            }
            Effect::Osd => {
                if let Some((h, x, y, w, hh, hl)) = with_app(|a| {
                    let (h, x, y, w, hh) = a.prepare_osd();
                    (h, x, y, w, hh, a.main_part)
                }) {
                    SetWindowPos(h, HWND_TOPMOST, x, y, w, hh, SWP_SHOWWINDOW | SWP_NOACTIVATE);
                    SetTimer(hl, T_OSD, 1500, null());
                }
            }
            Effect::Config => open_settings(),
            Effect::TrayMenu => {
                let Some((hl, lang)) = with_app(|a| (a.main_part, a.lang)) else { return };
                let m = CreatePopupMenu();
                AppendMenuW(m, MF_STRING, 1, ws(i18n::text(lang, T::MenuSettings)).as_ptr());
                AppendMenuW(m, MF_SEPARATOR, 0, null());
                AppendMenuW(m, MF_STRING, 2, ws(i18n::text(lang, T::MenuQuit)).as_ptr());
                let mut p = POINT::default();
                GetCursorPos(&mut p);
                SetForegroundWindow(hl);
                let cmd = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | TPM_RIGHTALIGN | TPM_NONOTIFY, p.x, p.y, 0, hl, null());
                PostMessageW(hl, WM_NULL, 0, 0);
                DestroyMenu(m);
                match cmd {
                    1 => open_settings(),
                    2 => run_effects(Effect::End),
                    _ => {}
                }
            }
            Effect::Menu(v, x, y) => {
                let Some((h, items)) = with_app(|a| (a.settings_window, a.choice_items(v))) else { return };
                let m = CreatePopupMenu();
                for (i, (t, sel)) in items.iter().enumerate() {
                    AppendMenuW(m, MF_STRING | if *sel { MF_CHECKED } else { 0 }, i + 1, ws(t).as_ptr());
                }
                let cmd = TrackPopupMenu(m, TPM_RETURNCMD | TPM_NONOTIFY, x, y, 0, h, null());
                DestroyMenu(m);
                if cmd > 0 {
                    with_app(|a| a.choose(v, cmd as usize));
                }
            }
            Effect::Snapshot => {
                // PrintWindow sends messages to the window synchronously: only outside the borrowed state
                let Some((h, mode)) = with_app(|a| {
                    let h = match &a.mode {
                        Mode::Snapshot { scene: Scene::Panel, .. } => a.panel,
                        Mode::Snapshot { scene: Scene::Osd | Scene::OsdEvening | Scene::OsdNight, .. } => a.osd,
                        _ => a.settings_window,
                    };
                    (h, a.mode.clone())
                }) else {
                    return;
                };
                if let Mode::Snapshot { path, .. } = mode {
                    match take_snapshot(h, &path) {
                        Ok(t) => {
                            let ids: Vec<String> = REJECTED_MESSAGES.lock().map(|v| v.iter().map(|m| format!("0x{m:04X}")).collect()).unwrap_or_default();
                            println!(
                                "Snapshot {} ({t}), messages rejected while borrowed: {} [{}]",
                                path.display(),
                                REJECTED.load(Ordering::Relaxed),
                                ids.join(" ")
                            );
                            with_app(|a| a.snapshot_done = true);
                        }
                        Err(e) => eprintln!("Snapshot failed: {e}"),
                    }
                }
            }
            Effect::MoveSettings(r) => {
                if let Some(h) = with_app(|a| a.settings_window) {
                    SetWindowPos(h, 0, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
                }
            }
            Effect::End => {
                let windows = with_app(|a| {
                    a.cleanup();
                    [a.settings_window, a.panel, a.osd, a.main_part]
                });
                if let Some(windows) = windows {
                    for h in windows {
                        if h != 0 {
                            DestroyWindow(h);
                        }
                    }
                }
                PostQuitMessage(0);
            }
        }
    }
}

fn open_settings() {
    unsafe {
        let Some((running, class, s_forced, dark, border, inst, icons, probe, title)) = with_app(|a| {
            (
                a.settings_window,
                window_class(&a.mode, "Settings"),
                a.forced_scale,
                a.f.dark,
                a.f.border,
                GetModuleHandleW(null()),
                a.window_icon,
                !a.is_normal(),
                window_title(&a.mode),
            )
        }) else {
            return;
        };
        if running != 0 {
            ShowWindow(running, SW_RESTORE);
            SetForegroundWindow(running);
            return;
        }
        let t = ws(&class);
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(window_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: inst,
            hIcon: icons.0,
            hCursor: LoadCursorW(0, IDC_ARROW as *const u16),
            hbrBackground: 0,
            lpszMenuName: null(),
            lpszClassName: t.as_ptr(),
            hIconSm: icons.1,
        };
        RegisterClassExW(&wc);
        let hmon = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
        let s = s_forced.unwrap_or_else(|| monitor_scale(hmon));
        let style = WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let dpi = (monitor_scale(hmon) * 96.0).round() as u32;
        let full = (SETTINGS_H * s).round() as i32;
        let mut r = RECT { left: 0, top: 0, right: (SETTINGS_W * s).round() as i32, bottom: full };
        AdjustWindowRectExForDpi(&mut r, style, 0, 0, dpi);
        let frame = (r.bottom - r.top) - full;
        // never taller than the work area (the rest scrolls); the snapshot modes keep the whole height for the pictures
        let client = match monitor_work_area(hmon) {
            Some((_, p)) if !probe => settings_client_px(s, p.bottom - p.top, frame),
            _ => full,
        };
        let (w, h) = (r.right - r.left, client + frame);
        let (x, y) = match monitor_work_area(hmon) {
            Some((_, p)) if !probe => ((p.left + p.right - w) / 2, ((p.top + p.bottom - h) / 2).max(p.top)),
            Some((c, _)) => (c.left + 40, c.top + 40),
            None => (CW_USEDEFAULT, CW_USEDEFAULT),
        };
        let hwnd = CreateWindowExW(0, t.as_ptr(), ws(title).as_ptr(), style, x, y, w, h, 0, 0, inst, null_mut());
        if hwnd == 0 {
            return;
        }
        set_frame(hwnd, dark, border);
        with_app(|a| {
            a.settings_window = hwnd;
            a.canvas[1] = None;
        });
        if probe {
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        } else {
            ShowWindow(hwnd, SW_SHOW);
            SetForegroundWindow(hwnd);
        }
    }
}

/// Window class: `Dimlark`, `DimlarkPanel`, ...; the demo modes use `DimlarkTest...`, never the class of the real app.
fn window_class(r: &Mode, cast: &str) -> String {
    match r {
        Mode::Normal => format!("{CLASS}{cast}"),
        Mode::Snapshot { .. } | Mode::Demo => format!("{CLASS}Test{cast}"),
    }
}

fn window_title(r: &Mode) -> &'static str {
    match r {
        Mode::Normal => TITLE,
        _ => "dimlark (demo)",
    }
}

fn register_class(name: &str, icons: (HICON, HICON)) {
    unsafe {
        let t = ws(name);
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: 0,
            lpfnWndProc: Some(window_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: GetModuleHandleW(null()),
            hIcon: icons.0,
            hCursor: LoadCursorW(0, IDC_ARROW as *const u16),
            hbrBackground: 0,
            lpszMenuName: null(),
            lpszClassName: t.as_ptr(),
            hIconSm: icons.1,
        };
        RegisterClassExW(&wc);
    }
}

/// Runs the app (or a test mode) and returns the exit code.
pub fn run(v: Options) -> i32 {
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let is_normal = v.mode == Mode::Normal;
        let icons = (draw::create_icon(&draw::icon_pixels(32), 32), draw::create_icon(&draw::icon_pixels(16), 16));
        let t_hl = window_class(&v.mode, "");
        let t_panel = window_class(&v.mode, "Panel");
        let t_osd = window_class(&v.mode, "Osd");
        for t in [&t_hl, &t_panel, &t_osd] {
            register_class(t, icons);
        }
        let inst = GetModuleHandleW(null());
        let title = window_title(&v.mode);
        let main_part = CreateWindowExW(WS_EX_TOOLWINDOW, ws(&t_hl).as_ptr(), ws(title).as_ptr(), WS_POPUP, 0, 0, 0, 0, 0, 0, inst, null_mut());
        let panel_ex = if is_normal { WS_EX_TOOLWINDOW | WS_EX_TOPMOST } else { WS_EX_TOOLWINDOW };
        let panel = CreateWindowExW(panel_ex, ws(&t_panel).as_ptr(), ws(title).as_ptr(), WS_POPUP, 0, 0, 360, 404, 0, 0, inst, null_mut());
        let osd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            ws(&t_osd).as_ptr(),
            ws(title).as_ptr(),
            WS_POPUP,
            0,
            0,
            220,
            48,
            0,
            0,
            inst,
            null_mut(),
        );
        if main_part == 0 || panel == 0 || osd == 0 {
            return 1;
        }
        // settings and state: only in normal mode (test modes write nothing to the data folder);
        // without APPDATA and USERPROFILE and without --config the settings stay only in memory
        let paths = config_path_for(&v.mode, v.config.as_deref());
        let (settings, config_path, state_path, mut state) = if let Some(cn) = paths {
            let d = cn.parent().map(Path::to_path_buf).unwrap_or_default();
            logfile::enable(d.join("log.txt"));
            let cs = d.join(config::STATE_FILE);
            let (n, loaded) = config::load(&cn);
            let (state0, state_loaded) = config::load_state(&cs);
            // first run, corrupt settings or a corrupt state during the evening: the running evening is skipped,
            // so that brightness does not suddenly drop and dimmed values are not stored as the pre-evening brightness
            let state = config::initial_state(state0.clone(), loaded, state_loaded, local_time_s(), &n.evening);
            if matches!(loaded, Loaded::New | Loaded::Corrupt) {
                let _ = config::save(&cn, &n);
            }
            if state != state0 || state_loaded == Loaded::Corrupt {
                let _ = config::save_state(&cs, &state);
            }
            // the settings could not be read (locked): only in memory, the user's settings are not overwritten
            let cn = (loaded != Loaded::Error).then_some(cn);
            (n, cn, Some(cs), state)
        } else if is_normal {
            (Config::default(), None, None, EveningState::default())
        } else {
            // demo: default settings; the plain demo shows evening dimming on, a frame decides by itself
            let mut n = Config::default();
            let frame = demo::get().frame.map(demo::frame);
            n.evening.enabled = frame.map_or(v.mode == Mode::Demo, |f| f.evening);
            (n, None, None, EveningState::default())
        };
        let lang = v.lang.unwrap_or_else(|| i18n::resolve(&settings.language));
        if !is_normal {
            state = EveningState::default();
        }
        let dark = v.dark.unwrap_or_else(|| !light_theme());
        let f = night_light(dark);
        // Windows Night light: the real registry only in normal mode; the demo modes get the samples of this PC in memory
        // (on with --night or a night frame, strength 50 % or by the frame; nothing with --demo-night-error)
        let mut night = if uses_real_registry(&v.mode) {
            NightLight::new(Box::new(night_light::WinRegistry))
        } else if demo::get().night_error {
            NightLight::new(Box::new(night_light::FakeRegistry::new(None, None)))
        } else {
            let frame_night = demo::get().frame.and_then(|k| demo::frame(k).night);
            let strength = frame_night.map_or(demo::NIGHT_DEMO_STRENGTH, |v| v.clamp(0, 100) as u8);
            NightLight::new(Box::new(night_light::FakeRegistry::demo(v.night || frame_night.is_some(), strength)))
        };
        // a live preview flag (field 70) left by a dimlark that ended without its exit (killed, power cut) is cleared once
        if is_normal && night.preview_set() == Ok(true) {
            match night.clear_preview() {
                Ok(_) => logfile::write("Windows Night light: a live preview flag left from before was cleared"),
                Err(e) => logfile::write(&format!("Windows Night light: clearing a live preview flag left from before failed: {}", e.text())),
            }
        }
        let night_status = night.status();
        if let Err(e) = &night_status {
            if is_normal {
                logfile::write(&e.text());
            }
        }
        let tray_icon = if is_normal || v.tray { draw::create_icon(&draw::tray_pixels(tray_icon_size(), light_taskbar()), tray_icon_size()) } else { 0 };
        let app = App {
            mode: v.mode.clone(),
            lang,
            demo_tray: v.tray && !is_normal,
            main_part,
            panel,
            osd,
            settings_window: 0,
            dark_choice: v.dark,
            f,
            forced_scale: v.scale,
            panel_scale: 1.0,
            osd_scale: 1.0,
            fonts: Vec::new(),
            canvas: [None, None, None],
            settings,
            config_path,
            state_path,
            state,
            monitors: Vec::new(),
            generation: 0,
            order: 0,
            all_slider: AllSlider::default(),
            all_idx: Vec::new(),
            dragging: None,
            dragged: 0,
            hover: None,
            tracking_leave: false,
            tray_icon,
            window_icon: icons,
            tray: false,
            msg_tray: RegisterWindowMessageW(ws("TaskbarCreated").as_ptr()),
            hook: 0,
            hook_permanent: false,
            saw_motion: false,
            hotkeys_ok: [true; HOTKEY_COUNT],
            recording: None,
            settings_hover: None,
            settings_scroll: 0.0,
            sys_taken: false,
            drag_to: false,
            // a Startup shortcut that points to another exe: shown, the switch repairs it
            startup_error: (is_normal && shortcut::startup_state(&std::env::current_exe().unwrap_or_default()) == shortcut::StartupState::Partial)
                .then(|| i18n::text(lang, T::StartupOther).to_string()),
            save_error: Default::default(),
            switch: PanelToggle::default(),
            panel_shown: false,
            morning_from: None,
            interval: 0,
            osd_kind: Osd::All,
            wheel: Wheel::default(),
            menu: Vec::new(),
            snapshot_done: false,
            closing: false,
            loaded_ms: 0,
            read_request: None,
            static_layer: None,
            tip_ms: 0,
            drawn_ms: 0,
            pending_band: None,
            night,
            night_status,
            night_failed: false,
            night_shown: None,
            night_pending: None,
            night_write_ms: 0,
            night_preview_active: false,
            night_clear_tries: 0,
            night_finish_pending: false,
            night_osd_on_write: false,
            strength_dragging: false,
            focus: None,
            focus_ring: false,
            settings_focus: None,
            settings_ring: false,
            settings_day: 0,
            slide: None,
        };
        APP.with(|a| *a.borrow_mut() = Some(app));
        for h in [panel, osd] {
            set_frame(h, dark, f.border);
        }
        with_app(|a| {
            a.load_monitors();
            if a.is_normal() {
                let mon: Vec<String> =
                    a.monitors.iter().map(|m| format!("{} = {} {}", m.name, m.info.device.trim_start_matches(r"\\.\"), m.info.model)).collect();
                logfile::write(&format!(
                    "dimlark {} started (normal mode, DDC/CI), monitors: {}; morning to {}",
                    env!("CARGO_PKG_VERSION"),
                    mon.join(", "),
                    a.day_levels_text()
                ));
                // an error was written above
                if let Ok(s) = &a.night_status {
                    logfile::write(&format!(
                        "Windows Night light: {}, strength {} % ({} K), schedule in Windows {}",
                        if s.on { "on" } else { "off" },
                        s.strength,
                        s.kelvin,
                        if s.schedule { "on" } else { "off" }
                    ));
                }
                // changes from Windows and the Settings app arrive as WM_DIM_NIGHT
                night_light::watch(a.main_part, WM_DIM_NIGHT);
                session_notifications(a.main_part, true);
                a.add_tray_icon();
                a.register_hotkeys();
            } else {
                // demo: day levels of the made-up monitors with DDC/CI for the panel and the settings
                a.state.day_levels = demo::day_levels(demo::get());
                if v.tray {
                    a.add_tray_icon();
                }
            }
            a.interval = 0;
            a.tick();
            a.schedule_trim();
            if !a.is_normal() {
                SetTimer(a.main_part, T_PLAN, 30_000, null());
            }
        });
        match &v.mode {
            Mode::Snapshot { scene, .. } => {
                // wait for the "read" of the fake monitors, then show the scene and take the picture
                let start = Instant::now();
                let mut msg: MSG = std::mem::zeroed();
                while start.elapsed() < Duration::from_millis(300) {
                    while PeekMessageW(&mut msg, 0, 0, 0, PM_REMOVE) != 0 {
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                match scene {
                    Scene::Panel => {
                        run_effects(Effect::ShowPanel);
                        if let Some(i) = v.focus {
                            with_app(|a| {
                                let order = a.panel_focus_order();
                                match order.get(i) {
                                    Some(&e) => a.set_focus(Some(e), true),
                                    None => snapshot_focus_fail(i, order.len()),
                                }
                            });
                        }
                    }
                    Scene::Settings => {
                        open_settings();
                        if let Some(i) = v.focus {
                            if i >= TABS.len() {
                                snapshot_focus_fail(i, TABS.len());
                            }
                            with_app(|a| a.focus_settings_row(Some(i)));
                        }
                    }
                    Scene::Osd => run_effects(Effect::Osd),
                    Scene::OsdEvening | Scene::OsdNight => {
                        with_app(|a| {
                            a.osd_kind = if *scene == Scene::OsdEvening {
                                Osd::Evening(true)
                            } else {
                                Osd::Night(a.night_status.as_ref().ok().filter(|s| s.on).map(|s| s.strength))
                            };
                        });
                        run_effects(Effect::Osd);
                    }
                }
                SetTimer(main_part, T_SNAPSHOT, 900, null());
            }
            Mode::Demo => run_effects(Effect::ShowPanel),
            Mode::Normal => {}
        }
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, 0, 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let ok = APP.with(|a| a.borrow().as_ref().map(|a| a.snapshot_done)).unwrap_or(false);
        if let Mode::Snapshot { .. } = v.mode {
            return if ok { 0 } else { 2 };
        }
        0
    }
}

/// `--focus` past the end of the keyboard order: said on the console, no picture.
fn snapshot_focus_fail(i: usize, n: usize) -> ! {
    eprintln!("dimlark: --focus {i}: this scene has {n} places, use 0 to {}", n.saturating_sub(1));
    std::process::exit(2);
}

#[link(name = "user32")]
extern "system" {
    fn PeekMessageW(m: *mut MSG, h: HWND, a: u32, b: u32, r: u32) -> BOOL;
}
const PM_REMOVE: u32 = 1;

/// Second start: if the app is already running, shows its panel and returns true.
pub fn show_running() -> bool {
    unsafe {
        let h = FindWindowW(ws(CLASS).as_ptr(), null());
        if h == 0 {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, &mut pid);
        AllowSetForegroundWindow(pid);
        PostMessageW(h, WM_DIM_SHOW, 0, 0);
        true
    }
}

/// The text of a failed settings write (file name and the error), `None` when it was saved.
fn save_error_text(path: &std::path::Path, r: &std::io::Result<()>) -> Option<String> {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    r.as_ref().err().map(|e| format!("{name}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reply_order_across_the_32_bit_wrap() {
        assert_eq!(expand_order(5, 5), 5);
        assert_eq!(expand_order(7, 3), 3);
        // the last request is just past 2^32, the reply was sent just before it: it stays older
        let current = (1u64 << 32) + 2;
        assert_eq!(expand_order(current, 0xFFFF_FFFE), 0xFFFF_FFFE);
        assert_eq!(expand_order(current, 1), (1u64 << 32) + 1);
        assert_eq!(expand_order(current, 2), current);
        // a low part newer than anything sent is never taken as newest
        assert!(expand_order(3, 9) < 3);
    }

    /// The wheel over the panel: a monitor row that monitor, the strength slider the Night light strength (never the
    /// brightness), the other rows below the monitors nothing.
    #[test]
    fn wheel_over_the_strength_slider_changes_the_strength() {
        let n = 3;
        assert_eq!(wheel_target(n, 100.0, 60.0, false), Some(Element::Main), "header: all monitors");
        assert_eq!(wheel_target(n, 100.0, monitor_y(1) + 10.0, false), Some(Element::Mon(1)));
        assert_eq!(wheel_target(n, 100.0, strength_cy(n), false), Some(Element::Strength));
        let (b0, b1) = strength_band(n);
        assert_eq!(wheel_target(n, 300.0, b0, false), Some(Element::Strength));
        assert_eq!(wheel_target(n, 300.0, b1 - 0.5, false), Some(Element::Strength));
        assert_eq!(wheel_target(n, 100.0, strength_cy(n), true), None, "Night light cannot be controlled: nothing");
        assert_eq!(wheel_target(n, 100.0, evening_y(n) + 10.0, false), None, "evening row: nothing");
        assert_eq!(wheel_target(n, 100.0, night_y(n) + 4.0, false), None, "Night light title: nothing");
        assert_eq!(wheel_target(n, 100.0, footer_y(n) + 20.0, false), None, "footer: nothing");
        assert_eq!(wheel_target(n, -1.0, strength_cy(n), false), None);
    }

    /// Alt+F4 and Alt+Space reach Windows unless a shortcut is being recorded.
    #[test]
    fn system_keys_reach_windows_outside_recording() {
        assert!(!settings_sys_key(WM_SYSKEYDOWN, false, false), "Alt+F4: DefWindowProc closes the window");
        assert!(!settings_sys_key(WM_SYSCHAR, false, false), "Alt+Space: DefWindowProc opens the window menu");
        assert!(!settings_sys_key(WM_SYSKEYUP, false, false));
        assert!(settings_sys_key(WM_SYSKEYDOWN, true, false), "recording: Alt+X is the new shortcut");
        // the recording ended with that press: its WM_SYSCHAR and WM_SYSKEYUP stay with it (no beep, no menu)
        assert!(settings_sys_key(WM_SYSCHAR, false, true));
        assert!(settings_sys_key(WM_SYSKEYUP, false, true));
        // the next Alt press outside recording goes to Windows again
        assert!(!settings_sys_key(WM_SYSKEYDOWN, false, true));
    }

    /// 1920 x 1080 at 125 %: the work area is about 1020 px high (taskbar 60), the settings are 946 CSS units = 1183 px.
    /// The window is cut to the work area and the rest scrolls, so Start with Windows and Language stay reachable.
    #[test]
    fn settings_fit_a_low_screen_and_scroll() {
        let (s, work, frame) = (1.25, 1020, 39);
        let client = settings_client_px(s, work, frame);
        assert_eq!(client, work - frame);
        let view = client as f32 / s;
        assert!(view < tab_y(Tab::Language) + 52.0, "without scrolling the last row would be cut");
        let max = settings_scroll_clamp(f32::MAX, view);
        assert!(tab_y(Tab::Language) + 52.0 - max <= view, "scrolled to the end the last row is whole");
        assert_eq!(settings_scroll_clamp(-50.0, view), 0.0);
        let (top, h) = scroll_thumb(max, view).unwrap();
        assert!((top + h - (view - 4.0)).abs() < 0.01, "at the end the bar touches the bottom");
        assert_eq!(scroll_thumb(0.0, view).unwrap().0, 4.0);
        // a screen high enough: the whole settings, no scrolling, no bar
        assert_eq!(settings_client_px(1.0, 1400, 31), SETTINGS_H as i32);
        assert_eq!(settings_scroll_clamp(100.0, SETTINGS_H), 0.0);
        assert_eq!(scroll_thumb(0.0, SETTINGS_H), None);
    }

    #[test]
    fn text_indicators_are_wide_enough() {
        // the Slovak "evening dimming on" is 172.7 wide in Segoe UI Variable 14 (measured in the first gate)
        assert!(osd_width(Osd::Evening(true)) - 48.0 - 16.0 >= 173.0);
        assert_eq!(osd_width(Osd::Night(None)), osd_width(Osd::NightFailed));
        assert_eq!(osd_width(Osd::Night(Some(50))), osd_width(Osd::All), "the strength has a bar like the brightness");
        assert_eq!(osd_width(Osd::All), 220.0, "the brightness indicator keeps its size");
        // the icon and a short text are centred together; a long text starts 16 from the edge
        assert_eq!(osd_text_x(264.0, 100.0), 66.0);
        assert_eq!(osd_text_x(264.0, 300.0), 16.0);
    }

    /// --demo and the snapshot modes never get the real registry and never a path to the settings, even with --config.
    #[test]
    fn test_modes_get_no_registry_and_no_config_path() {
        let file = Path::new("settings-test.json");
        let modes = [
            Mode::Demo,
            Mode::Snapshot { path: PathBuf::from("a.png"), scene: Scene::Panel },
            Mode::Snapshot { path: PathBuf::from("b.png"), scene: Scene::Settings },
            Mode::Snapshot { path: PathBuf::from("c.png"), scene: Scene::Osd },
        ];
        for m in &modes {
            assert!(!uses_real_registry(m), "{m:?}");
            assert_eq!(config_path_for(m, Some(file)), None, "{m:?}");
            assert_eq!(config_path_for(m, None), None, "{m:?}");
        }
        assert!(uses_real_registry(&Mode::Normal));
        assert!(config_path_for(&Mode::Normal, Some(file)).is_some());
    }

    /// A write that fails (here a read-only config.json) is reported, never silently taken as saved.
    #[test]
    fn failed_save_is_reported() {
        let dir = std::env::temp_dir().join(format!("dimlark-save-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.json");
        std::fs::write(&path, "{}").unwrap();
        let writable = std::fs::metadata(&path).unwrap().permissions();
        let mut p = writable.clone();
        p.set_readonly(true);
        std::fs::set_permissions(&path, p).unwrap();
        let r = config::save(&path, &config::Config::default());
        let text = save_error_text(&path, &r);
        std::fs::set_permissions(&path, writable).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(r.is_err(), "a read-only config.json cannot be replaced");
        assert!(text.is_some_and(|t| t.starts_with("config.json: ")));
        assert_eq!(save_error_text(&path, &Ok(())), None);
        assert!(i18n::text(i18n::Lang::En, T::SaveFailed).contains("{0}"));
        assert!(i18n::text(i18n::Lang::Sk, T::SaveFailed).contains("{0}"));
    }

    #[test]
    fn panel_layout_matches_visual() {
        // panel: 3 monitors, height 404 (design) + night light row 56 + 12 = 472, rows of 52
        assert_eq!(panel_height(3), 476.0);
        assert_eq!(monitor_y(0), 122.0);
        assert_eq!(evening_y(3), 307.0);
        assert_eq!(night_y(3), 355.0);
        assert_eq!(footer_y(3), 427.0);
        // strength slider: 0 to 100 % like the Windows slider, under the caption, above the footer, clear of the switch
        assert_eq!(strength_from_x(STRENGTH_X0 - 30.0, STRENGTH_X0, STRENGTH_X1), 0);
        assert_eq!(strength_from_x(STRENGTH_X1 + 30.0, STRENGTH_X0, STRENGTH_X1), 100);
        assert_eq!(strength_from_x(STRENGTH_X0 + (STRENGTH_X1 - STRENGTH_X0) * 0.27, STRENGTH_X0, STRENGTH_X1), 27);
        assert!(strength_band(3).1 <= footer_y(3), "slider above the footer");
        assert!(strength_cy(3) - 10.0 >= night_y(3) + 36.0, "the slider thumb is below the caption");
        assert!(panel_ring(3, Element::Strength).1 >= night_y(3) + 36.0, "the focus ring of the strength is below the caption");
        assert!(night_y(3) + 8.0 + 20.0 <= night_y(3) + 36.0, "the switch is above the slider");
        assert_eq!(STRENGTH_X1, MON_X1, "the strength slider ends where the monitor sliders end");
        // settings tabs of 52 + 2, group headings 26 above the first tab of the group
        for w in TABS.windows(2) {
            assert!(w[1].1 - w[0].1 == 54.0 || w[1].1 - w[0].1 == 96.0, "{w:?}");
        }
        assert_eq!(Y_HEADINGS.map(|y| y + 26.0), [TABS[0].1, tab_y(Tab::Evening), tab_y(Tab::Startup)]);
        assert_eq!(value_from_x(MAIN_X0, MAIN_X0, MAIN_X1), 0, "the edge is 0%");
        assert_eq!(value_from_x(MAIN_X1 + 50.0, MAIN_X0, MAIN_X1), 100);
        // the "Morning brightness" tab: three fields aligned right, no overlap, right of the subtitle
        let r = SETTINGS_W - 28.0 - 16.0;
        assert_eq!(day_field_x(r, 3, 2) + FIELD_DAY.0, r);
        assert_eq!(day_field_x(r, 3, 1) + FIELD_DAY.0 + FIELD_DAY.1, day_field_x(r, 3, 2));
        assert_eq!(day_field_x(r, 3, 0), 248.0);
        assert_eq!(TABS[TABS.len() - 1].1 + 52.0 + 22.0, SETTINGS_H, "last tab with the same margin as before");
        assert_eq!(value_from_x(MAIN_X0 + (MAIN_X1 - MAIN_X0) * 0.66, MAIN_X0, MAIN_X1), 66);
    }

    /// The window class and title never use the name of the older private app.
    #[test]
    fn class_without_old_name() {
        for t in [CLASS, TITLE] {
            assert!(!t.to_ascii_lowercase().contains(concat!("j", "as")), "{t}");
        }
        assert!(CLASS.starts_with("Dimlark"));
        // demo windows never take the class of the real app (a running dimlark finds its window by class)
        for m in [Mode::Demo, Mode::Snapshot { path: PathBuf::new(), scene: Scene::Panel }] {
            for c in ["", "Panel", "Osd", "Settings"] {
                assert!(window_class(&m, c).starts_with("DimlarkTest"), "{m:?} {c}");
            }
            assert_eq!(window_title(&m), "dimlark (demo)");
        }
        assert_eq!(window_class(&Mode::Normal, ""), CLASS);
    }

    #[test]
    fn toggle_hotkeys_do_not_repeat() {
        let base = config::MOD_CONTROL | config::MOD_ALT;
        assert_eq!(hotkey_mods(HK_EVENING, base), base | MOD_NOREPEAT);
        assert_eq!(hotkey_mods(HK_NIGHT, base), base | MOD_NOREPEAT);
        for i in [HK_ALL_UP, HK_ALL_DOWN, HK_ONE_UP, HK_ONE_DOWN] {
            assert_eq!(hotkey_mods(i, base), base, "brightness hotkey {i} repeats while held");
        }
    }

    #[test]
    fn night_write_coalescing_bounds_stamp_ahead() {
        // live drag while on: 200 ms spacing until the stamp is 5 s ahead of the clock, then 1000 ms
        assert_eq!(night_write_wait_ms(0, 0, true), NIGHT_DRAG_MS as u32);
        assert_eq!(night_write_wait_ms(120, 0, true), 80);
        assert_eq!(night_write_wait_ms(200, 0, true), 0);
        assert_eq!(night_write_wait_ms(200, NIGHT_MAX_AHEAD_S, true), (NIGHT_SLOW_MS - 200) as u32);
        assert_eq!(night_write_wait_ms(1000, NIGHT_MAX_AHEAD_S, true), 0);
        // while off: always 1000 ms spacing (no live screen preview needed)
        assert_eq!(night_write_wait_ms(250, 0, false), 750);
        assert_eq!(night_write_wait_ms(1000, 0, false), 0);
        // 10 s simulated drag (every 50 ms) using the same wait rule + real NightLight over FakeRegistry
        let base_s = night_light::samples::STAMP + 10;
        let now_ms = std::rc::Rc::new(std::cell::Cell::new(0u64));
        let clk = now_ms.clone();
        let reg = night_light::FakeRegistry::demo(true, 50);
        let mut nl = NightLight::with_clock(Box::new(reg.clone()), Box::new(move || (base_s + clk.get() / 1000, 42)));
        let mut last_write_ms = 0u64;
        let mut wrote_once = false;
        let mut max_ahead = 0u64;
        for step in 0..200u64 {
            let t = step * 50;
            now_ms.set(t);
            let elapsed = if wrote_once { t - last_write_ms } else { NIGHT_SLOW_MS };
            if night_write_wait_ms(elapsed, nl.stamp_ahead_s(), true) == 0 {
                let s = ((step * 3) % 101) as u8;
                nl.set_strength_preview(s).unwrap();
                last_write_ms = t;
                wrote_once = true;
                max_ahead = max_ahead.max(nl.stamp_ahead_s());
            }
        }
        now_ms.set(now_ms.get() + night_light::PREVIEW_PULSE_MS);
        nl.clear_preview().unwrap();
        assert!(max_ahead <= NIGHT_MAX_AHEAD_S, "stamp stayed within {NIGHT_MAX_AHEAD_S} s during a 10 s drag, got {max_ahead}");
        assert!(nl.stamp_ahead_s() <= NIGHT_MAX_AHEAD_S + 1);
    }

    // --- the App with a registry in memory (no window: HWND 0, timers do nothing, the log is off in tests) ---

    fn test_app(reg: night_light::FakeRegistry) -> App {
        let night = NightLight::with_clock(Box::new(reg), Box::new(|| (night_light::samples::STAMP + 100, 42)));
        let night_status = night.status();
        App {
            mode: Mode::Demo,
            lang: Lang::En,
            demo_tray: false,
            main_part: 0,
            panel: 0,
            osd: 0,
            settings_window: 0,
            dark_choice: None,
            f: night_light(false),
            forced_scale: None,
            panel_scale: 1.0,
            osd_scale: 1.0,
            fonts: Vec::new(),
            canvas: [None, None, None],
            settings: Config::default(),
            config_path: None,
            state_path: None,
            state: EveningState::default(),
            monitors: Vec::new(),
            generation: 0,
            order: 0,
            all_slider: AllSlider::default(),
            all_idx: Vec::new(),
            dragging: None,
            dragged: 0,
            hover: None,
            tracking_leave: false,
            tray_icon: 0,
            window_icon: (0, 0),
            tray: false,
            msg_tray: 0,
            hook: 0,
            hook_permanent: false,
            saw_motion: false,
            hotkeys_ok: [true; HOTKEY_COUNT],
            recording: None,
            settings_hover: None,
            settings_scroll: 0.0,
            sys_taken: false,
            drag_to: false,
            startup_error: None,
            save_error: Default::default(),
            switch: PanelToggle::default(),
            panel_shown: false,
            morning_from: None,
            interval: 0,
            osd_kind: Osd::All,
            wheel: Wheel::default(),
            menu: Vec::new(),
            snapshot_done: false,
            closing: false,
            loaded_ms: 0,
            read_request: None,
            static_layer: None,
            tip_ms: 0,
            drawn_ms: 0,
            pending_band: None,
            night,
            night_status,
            night_failed: false,
            night_shown: None,
            night_pending: None,
            night_write_ms: 0,
            night_preview_active: false,
            night_clear_tries: 0,
            night_finish_pending: false,
            night_osd_on_write: false,
            strength_dragging: false,
            focus: None,
            focus_ring: false,
            settings_focus: None,
            settings_ring: false,
            settings_day: 0,
            slide: None,
        }
    }

    fn reg_settings(reg: &night_light::FakeRegistry) -> night_light::SettingsInfo {
        night_light::decode_settings(reg.0.borrow().settings.as_ref().unwrap()).unwrap()
    }
    fn reg_strength(reg: &night_light::FakeRegistry) -> u8 {
        night_light::strength_from_k(reg_settings(reg).kelvin)
    }
    fn reg_on(reg: &night_light::FakeRegistry) -> bool {
        night_light::decode_state(reg.0.borrow().state.as_ref().unwrap()).unwrap().on
    }
    fn writes(reg: &night_light::FakeRegistry) -> usize {
        reg.0.borrow().writes
    }

    /// Switch during a drag, the coalesced write still waiting (before T_NIGHT): the value is stored, then switched;
    /// T_NIGHT coming after the switch writes nothing more.
    #[test]
    fn switch_before_the_waiting_strength_write() {
        let reg = night_light::FakeRegistry::demo(false, 50);
        let mut a = test_app(reg.clone());
        a.night_write_ms = now_ms();
        a.change_strength(80);
        assert_eq!(a.night_pending, Some(80), "coalesced: waits for T_NIGHT");
        a.toggle_night("test");
        assert_eq!(a.night_pending, None);
        assert!(reg_on(&reg));
        assert_eq!(reg_strength(&reg), 80);
        assert!(!reg_settings(&reg).preview);
        let w = writes(&reg);
        a.on_night_timer(&mut Vec::new());
        a.end_strength_drag(false);
        a.on_night_clear_timer(&mut Vec::new());
        assert_eq!(writes(&reg), w, "nothing written twice after the switch");
        assert!(!a.night_preview_active);
    }

    /// The other order: the strength was written with the preview flag (after T_NIGHT), the drag ended, and the switch
    /// comes before T_NIGHT_CLEAR. The switch clears field 70, the late timer writes nothing.
    #[test]
    fn switch_after_the_preview_write_before_the_clear() {
        let reg = night_light::FakeRegistry::demo(true, 50);
        let mut a = test_app(reg.clone());
        a.change_strength(80);
        assert!(a.night_preview_active && reg_settings(&reg).preview);
        a.end_strength_drag(false);
        a.toggle_night("test");
        assert!(!reg_on(&reg));
        assert!(!reg_settings(&reg).preview);
        assert!(!a.night_preview_active);
        assert_eq!(reg_strength(&reg), 80);
        let w = writes(&reg);
        a.on_night_clear_timer(&mut Vec::new());
        assert_eq!(writes(&reg), w);
    }

    /// A new drag starts before T_NIGHT_CLEAR of the last one: the flag stays during the new drag and goes off after it.
    #[test]
    fn new_drag_before_the_clear_keeps_the_flag_until_its_end() {
        let reg = night_light::FakeRegistry::demo(true, 50);
        let mut a = test_app(reg.clone());
        a.change_strength(70);
        a.end_strength_drag(false);
        a.night_write_ms = now_ms();
        a.change_strength(60);
        assert_eq!(a.night_pending, Some(60));
        a.on_night_clear_timer(&mut Vec::new());
        assert!(reg_settings(&reg).preview, "not cleared in the middle of the new drag");
        a.on_night_timer(&mut Vec::new());
        assert_eq!(reg_strength(&reg), 60);
        a.end_strength_drag(false);
        a.on_night_clear_timer(&mut Vec::new());
        assert!(!reg_settings(&reg).preview);
        assert!(!a.night_preview_active);
        assert_eq!(reg_strength(&reg), 60);
    }

    /// The clear fails (pokus B2-08): the flag is still known as set, and the exit clears it.
    #[test]
    fn failed_clear_is_remembered_and_the_exit_clears_it() {
        let reg = night_light::FakeRegistry::demo(true, 50);
        let mut a = test_app(reg.clone());
        a.change_strength(70);
        a.end_strength_drag(false);
        reg.0.borrow_mut().fail_write = Some(night_light::Key::Settings);
        let mut ef = Vec::new();
        a.on_night_clear_timer(&mut ef);
        assert!(matches!(ef.as_slice(), [Effect::Osd]));
        assert_eq!(a.osd_kind, Osd::NightFailed);
        assert!(a.night_preview_active, "the flag is still there");
        assert!(reg_settings(&reg).preview);
        reg.0.borrow_mut().fail_write = None;
        a.flush_night();
        assert!(!reg_settings(&reg).preview);
        assert!(!a.night_preview_active);
        assert_eq!(reg_strength(&reg), 70);
    }

    /// The clear fails once, then the registry is fine (pokus P2-W1): T_NIGHT_CLEAR is planned again, the next try
    /// clears field 70 without a new drag, the OSD shows the first failure only; after NIGHT_CLEAR_TRIES failures in
    /// a row nothing more is planned (the exit still clears it).
    #[test]
    fn failed_clear_is_tried_again_until_it_works() {
        let reg = night_light::FakeRegistry::demo(true, 50);
        let mut a = test_app(reg.clone());
        a.change_strength(70);
        a.end_strength_drag(false);
        reg.0.borrow_mut().fail_write = Some(night_light::Key::Settings);
        let mut ef = Vec::new();
        a.on_night_clear_timer(&mut ef);
        assert_eq!(ef.len(), 1);
        assert_eq!(a.night_clear_tries, 1, "a new try is planned");
        a.on_night_clear_timer(&mut ef);
        assert_eq!(ef.len(), 1, "no second OSD for the same failure");
        assert_eq!(a.night_clear_tries, 2);
        reg.0.borrow_mut().fail_write = None;
        a.refresh_night(true);
        a.on_night_clear_timer(&mut ef);
        assert!(!reg_settings(&reg).preview, "cleared by the planned try");
        assert!(!a.night_preview_active);
        assert_eq!(a.night_clear_tries, 0);
        assert_eq!(reg_strength(&reg), 70);
        // failing every time: at most NIGHT_CLEAR_TRIES tries are planned
        a.night_write_ms = 0;
        a.change_strength(60);
        assert!(a.night_preview_active && reg_settings(&reg).preview);
        a.end_strength_drag(false);
        reg.0.borrow_mut().fail_write = Some(night_light::Key::Settings);
        for _ in 0..NIGHT_CLEAR_TRIES + 3 {
            a.on_night_clear_timer(&mut Vec::new());
        }
        assert_eq!(a.night_clear_tries, NIGHT_CLEAR_TRIES);
        assert!(a.night_preview_active);
        reg.0.borrow_mut().fail_write = None;
        a.flush_night();
        assert!(!reg_settings(&reg).preview);
    }

    /// Storing the waiting strength before a switch fails: nothing is switched, the value waits for T_NIGHT again.
    #[test]
    fn failed_store_before_the_switch_keeps_the_value_and_does_not_switch() {
        let reg = night_light::FakeRegistry::demo(false, 50);
        let mut a = test_app(reg.clone());
        a.night_write_ms = now_ms();
        a.change_strength(80);
        reg.0.borrow_mut().fail_write = Some(night_light::Key::Settings);
        a.toggle_night("test");
        assert!(!reg_on(&reg), "not switched");
        assert_eq!(a.night_pending, Some(80), "the value is not dropped");
        assert_eq!(a.osd_kind, Osd::NightFailed);
        reg.0.borrow_mut().fail_write = None;
        a.on_night_timer(&mut Vec::new());
        assert_eq!(reg_strength(&reg), 80);
    }

    /// Exit or sign-out in the middle of a drag: the waiting value is written and the flag is not left behind.
    #[test]
    fn exit_during_a_drag_writes_the_value_without_the_flag() {
        let reg = night_light::FakeRegistry::demo(true, 50);
        let mut a = test_app(reg.clone());
        a.change_strength(70);
        a.night_write_ms = now_ms();
        a.change_strength(90);
        assert_eq!(a.night_pending, Some(90));
        a.flush_night();
        assert_eq!(reg_strength(&reg), 90);
        assert!(!reg_settings(&reg).preview);
        assert!(!a.night_preview_active);
    }

    /// The knob slides 150 ms with an ease out (fast start, soft end) and ends exactly on or off.
    #[test]
    fn switch_knob_eases_out() {
        assert_eq!(switch_progress(0, true), 0.0);
        assert_eq!(switch_progress(SWITCH_MS, true), 1.0);
        assert_eq!(switch_progress(SWITCH_MS * 3, true), 1.0);
        assert_eq!(switch_progress(0, false), 1.0);
        assert_eq!(switch_progress(SWITCH_MS, false), 0.0);
        let half = switch_progress(SWITCH_MS / 2, true);
        assert!(half > 0.8 && half < 0.95, "ease out: past the middle at half time, {half}");
        // the knob never goes back
        let mut last = 0.0;
        for t in 0..=SWITCH_MS {
            let p = switch_progress(t, true);
            assert!(p >= last);
            last = p;
        }
        // no window shown (tests, snapshots): nothing slides
        let mut a = test_app(night_light::FakeRegistry::demo(true, 50));
        a.toggle_evening();
        assert!(a.slide.is_none());
        assert_eq!(a.switch_pos(Slide::Evening, true), 1.0);
    }

    #[test]
    fn panel_keyboard_order_and_steps() {
        use Element::*;
        assert_eq!(panel_focus_order(true, &[true, false, true], false), vec![Main, Mon(0), Mon(2), Evening, Night, Strength, Gear]);
        assert_eq!(panel_focus_order(false, &[], true), vec![Evening, Night, Gear], "no slider without a value");
        let order = panel_focus_order(true, &[true], false);
        assert_eq!(next_focus(&order, None, false), Some(Main));
        assert_eq!(next_focus(&order, None, true), Some(Gear));
        assert_eq!(next_focus(&order, Some(Gear), false), Some(Main), "Tab wraps around");
        assert_eq!(next_focus(&order, Some(Main), true), Some(Gear));
        assert_eq!(next_focus(&order, Some(Night), false), Some(Strength));
        assert_eq!(next_focus::<Element>(&[], None, false), None);
        // arrows 1, Page Up and Down 10 (up is more), Home and End the ends, kept within 0 to 100
        assert_eq!(slider_key(VK_RIGHT, 50, 1, 10), Some(51));
        assert_eq!(slider_key(VK_UP, 50, 1, 10), Some(51));
        assert_eq!(slider_key(VK_LEFT, 50, 1, 10), Some(49));
        assert_eq!(slider_key(VK_DOWN, 0, 1, 10), Some(0));
        assert_eq!(slider_key(VK_PRIOR, 95, 1, 10), Some(100));
        assert_eq!(slider_key(VK_NEXT, 50, 1, 10), Some(40));
        assert_eq!(slider_key(VK_HOME, 50, 1, 10), Some(0));
        assert_eq!(slider_key(VK_END, 50, 1, 10), Some(100));
        assert_eq!(slider_key(VK_SPACE, 50, 1, 10), None);
        // every focus ring lies inside the band that is redrawn for its element
        let n = 3;
        for e in panel_focus_order(true, &[true, true, true], false) {
            let (_, y, _, h, _) = panel_ring(n, e);
            let (b0, b1) = match e {
                Main => MAIN_BAND,
                Mon(i) => monitor_band(i),
                Evening => (evening_y(n) - 6.0, evening_y(n) + 42.0),
                Night => (night_y(n) - 6.0, night_y(n) + 66.0),
                Strength => strength_band(n),
                Gear => (footer_y(n), panel_height(n)),
            };
            assert!(y >= b0 && y + h <= b1, "{e:?}: ring {y}..{} outside {b0}..{b1}", y + h);
        }
        // the 2 DIP line of a ring never crosses a slider thumb (radius 10): it goes around the thumb or stays clear of it
        let cy = strength_cy(n);
        for e in [Night, Strength] {
            let (_, y, _, h, _) = panel_ring(n, e);
            assert!(y + 2.0 <= cy - 10.0 && y + h - 2.0 >= cy + 10.0, "{e:?}: ring {y}..{} crosses the thumb", y + h);
        }
        for i in 0..n {
            let (_, y, _, h, _) = panel_ring(n, Mon(i));
            let c = monitor_y(i) + 26.0;
            assert!(y + 2.0 <= c - 10.0 && y + h - 2.0 >= c + 10.0);
        }
    }

    /// The keys in a panel: Tab reaches the strength, the keys change it (written like the wheel), Space switches.
    #[test]
    fn panel_keys_change_the_strength_and_switch() {
        let reg = night_light::FakeRegistry::demo(true, 50);
        let mut a = test_app(reg.clone());
        let mut ef = Vec::new();
        a.panel_key(VK_TAB, &mut ef);
        assert_eq!((a.focus, a.focus_ring), (Some(Element::Evening), true), "no monitors: the first stop is the evening");
        a.panel_key(VK_TAB, &mut ef);
        a.panel_key(VK_TAB, &mut ef);
        assert_eq!(a.focus, Some(Element::Strength));
        a.panel_key(VK_RIGHT, &mut ef);
        assert_eq!(a.night_strength(), Some(51));
        a.panel_key(VK_PRIOR, &mut ef);
        assert_eq!(a.night_strength(), Some(61));
        a.panel_key(VK_HOME, &mut ef);
        assert_eq!(a.night_strength(), Some(0));
        a.on_night_timer(&mut ef);
        a.on_night_clear_timer(&mut ef);
        assert_eq!(reg_strength(&reg), 0);
        assert!(!reg_settings(&reg).preview);
        // back to the Night light switch: Space switches it off
        a.focus = Some(Element::Night);
        a.panel_key(VK_SPACE, &mut ef);
        assert!(!reg_on(&reg));
        // Space on the evening switches the evening dimming
        a.focus = Some(Element::Evening);
        let before = a.settings.evening.enabled;
        a.panel_key(VK_RETURN, &mut ef);
        assert_ne!(a.settings.evening.enabled, before);
        // a click hides the ring, the focus moves there
        a.set_focus(Some(Element::Gear), false);
        assert!(!a.focus_ring);
    }

    /// The settings: Tab and the arrows go through the rows, a slider row takes the arrows, the window scrolls to the row.
    #[test]
    fn settings_keys_move_and_change() {
        let reg = night_light::FakeRegistry::demo(true, 50);
        let mut a = test_app(reg.clone());
        let mut ef = Vec::new();
        a.settings_nav_key(VK_TAB, &mut ef);
        assert_eq!((a.settings_focus, a.settings_ring), (Some(0), true));
        a.settings_nav_key(VK_DOWN, &mut ef);
        assert_eq!(a.settings_focus, Some(1));
        a.settings_nav_key(VK_UP, &mut ef);
        a.settings_nav_key(VK_UP, &mut ef);
        assert_eq!(a.settings_focus, Some(0), "Up stops at the first row");
        let from = TABS.iter().position(|t| t.0 == Tab::From).unwrap();
        a.focus_settings_row(Some(from));
        let t = a.settings.evening.target;
        a.settings_nav_key(VK_RIGHT, &mut ef);
        assert_eq!(a.settings.evening.target, (t + 5).min(MAX));
        a.settings_nav_key(VK_HOME, &mut ef);
        assert_eq!(a.settings.evening.target, MIN);
        let strength = TABS.iter().position(|t| t.0 == Tab::NightStrength).unwrap();
        a.focus_settings_row(Some(strength));
        a.settings_nav_key(VK_LEFT, &mut ef);
        assert_eq!(a.night_strength(), Some(49));
        a.on_night_timer(&mut ef);
        a.on_night_clear_timer(&mut ef);
        assert_eq!(reg_strength(&reg), 49);
        // Space on the Startup row switches it (test mode: no shortcut is written)
        let startup = TABS.iter().position(|t| t.0 == Tab::Startup).unwrap();
        a.focus_settings_row(Some(startup));
        a.settings_nav_key(VK_SPACE, &mut ef);
        assert!(a.settings.start_with_windows);
        // scrolling keeps the focused row whole: 600 high, last row
        let last = TABS[TABS.len() - 1].1;
        let oy = settings_scroll_to(0.0, last, 600.0);
        assert!(oy <= last - 8.0 && last + 52.0 <= oy + 600.0, "{oy}");
        assert_eq!(settings_scroll_to(oy, TABS[0].1, 600.0), TABS[0].1 - 8.0);
        assert_eq!(settings_scroll_to(100.0, 300.0, 600.0), 100.0, "a visible row does not scroll");
    }
}
