// Windows of the app: a hidden main window (tray icon, hotkeys, messages from monitor threads, evening timer, wake-up,
// monitor change), the panel at the icon, a small indicator like the volume one, and the settings window.
// Everything is drawn by GDI into an own bitmap (draw.rs). The UI thread never calls dxva2 (monitors.rs).
//
// Re-entrancy: functions to which Windows sends a message synchronously (ShowWindow, SetForegroundWindow, SetWindowPos,
// TrackPopupMenu, DestroyWindow) are called only after the App state is released (Effect), never while it is borrowed.
use crate::config::{self, Config, Hotkey, Loaded, HK_ALL_DOWN, HK_ALL_UP, HK_EVENING, HK_NIGHT, HK_ONE_DOWN, HK_ONE_UP, HOTKEY_COUNT, WHEEL_STEPS};
use crate::demo;
use crate::draw::{self, icon_font, mix, Bounds, Canvas, Font};
use crate::ffi::*;
use crate::i18n::{self, Lang, T};
use crate::logfile;
use crate::logic::{self, *};
use crate::monitors::{self, Layout, MonitorInfo, Worker, WM_DIM_ERROR, WM_DIM_READ, WM_DIM_WRITTEN};
use crate::night_light::{self, ColorController};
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
/// One-shot during a temperature drag: deferred ramp write (at most about 30 per second, the last value wins).
const T_NIGHT: usize = 8;
const NIGHT_MS: u64 = 33;
const WM_WTSSESSION_CHANGE: u32 = 0x02B1;
const WTS_SESSION_UNLOCK: usize = 0x8;
const WTS_SESSION_LOGOFF: usize = 0x6;

/// Unlock and sign-out messages (wtsapi32 loads only in normal mode, test modes do not need it).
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
}

#[derive(Clone, Debug, PartialEq)]
pub enum Mode {
    Normal,
    /// Picture of a demo window: own class, made-up monitors (demo.rs), no tray, hotkeys, hook or writes; exits after.
    Snapshot {
        path: PathBuf,
        scene: Scene,
    },
    /// Demo: made-up monitors, panel always open; no DDC/CI, colours, hotkeys, hook, mutex or files; tray icon only with --tray.
    Demo,
}

/// Only the normal mode changes real monitor colours; the demo and snapshot modes get a ramp that does nothing.
fn uses_real_gamma(mode: &Mode) -> bool {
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
    /// Demo modes: night light on (--night), monitor colours do not change.
    pub night: bool,
    /// `--config <file>`: settings from this file, state.json and log.txt in the same folder.
    pub config: Option<PathBuf>,
    /// `--lang`: window language of the demo modes (overrides config.json).
    pub lang: Option<Lang>,
    /// `--tray`: the demo also shows its tray icon (for measuring).
    pub tray: bool,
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
}

impl K<'_> {
    fn o(&self, x: f32, y: f32, w: f32, h: f32) -> Bounds {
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
        let (x, y, rr) = (cx * self.s, cy * self.s, r * self.s);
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
/// Night light row (title 20, temperature slider 20) below the evening.
fn night_y(n: usize) -> f32 {
    evening_y(n) + 36.0 + 12.0
}
fn footer_y(n: usize) -> f32 {
    night_y(n) + 40.0 + 12.0
}
fn panel_height(n: usize) -> f32 {
    footer_y(n) + 49.0
}
/// Small temperature slider in the panel (2700 K left, 6500 K right) and the middle of its row.
const TEMP_X0: f32 = 59.0;
const TEMP_X1: f32 = 229.0;
fn temp_cy(n: usize) -> f32 {
    night_y(n) + 31.0
}
fn temp_band(n: usize) -> (f32, f32) {
    (temp_cy(n) - 12.0, temp_cy(n) + 12.0)
}
/// Temperature from a position on the slider (in 100 K steps, at most 6400 K: 6500 K is normal and the switch would not react).
fn temp_from_x(x: f32, x0: f32, x1: f32) -> i32 {
    let p = ((x - x0) / (x1 - x0)).clamp(0.0, 1.0);
    crate::logic::clamp_night_k(((night_light::K_MIN as f32 + p * (night_light::K_NORMAL - night_light::K_MIN) as f32) / 100.0).round() as i32 * 100)
}
/// Temperature as 0 to 100 % of the slider.
fn temp_percent(k: i32) -> i32 {
    ((night_light::clamp_k(k) - night_light::K_MIN) as f32 * 100.0 / (night_light::K_NORMAL - night_light::K_MIN) as f32).round() as i32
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
    /// Night light row (a click toggles).
    Night,
    /// Night light temperature slider.
    Temperature,
    Gear,
}

// --- Settings layout (CSS units) ---

const SETTINGS_W: f32 = 680.0;
const SETTINGS_H: f32 = 946.0;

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
    NightAuto,
    Temperature,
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
    (Tab::NightAuto, 668.0),
    (Tab::Temperature, 722.0),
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
    /// Night light: temperature, or off.
    Night(Option<i32>),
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
    /// Night light: colour ramp of the monitors (normal mode WinGamma, test modes NoGamma).
    night_light: ColorController,
    /// Temperature waiting to be written (drag, at most once per 33 ms) and the time of the last write.
    night_pending: Option<i32>,
    night_write_ms: u64,
    /// Last ramp check (about every 30 s while night light is on).
    check_ms: u64,
    /// Dragging the temperature slider in the settings.
    temp_dragging: bool,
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
        let dragged_temperature = self.dragging == Some(Element::Temperature);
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
        // night light: new list of monitors; after a monitor change or wake-up Windows often resets the ramp
        let dev: Vec<(String, String)> = self.monitors.iter().map(|m| (m.info.device.clone(), m.name.clone())).collect();
        self.night_light.set_monitors(&dev);
        // always the plan target (normal in the morning after wake-up, not the night night_light.k; not the pending value), the same value again too
        let k = temperature_to_write(self.night_target().k, false).unwrap_or(night_light::K_NORMAL);
        if !self.night_light.locked && (k < night_light::K_NORMAL || self.night_light.k < night_light::K_NORMAL) {
            logfile::write(&format!("night light: monitors loaded again, ramp {k} K again"));
            self.apply_temperature(k, true);
        }
        if dragged_temperature {
            // temperature drag interrupted: save settings and state as on release
            self.end_temperature_drag();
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
        // night light in test modes too (they have NoGamma: monitor colours do not change)
        let night_fast = self.night_tick();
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
        let ms = if fast || night_fast { 1000 } else { 30_000 };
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

    /// When and to what the morning returns (day levels from the settings); `short` for a narrow font (without "from").
    fn evening_label_text(&self, short: bool) -> String {
        let v = &self.settings.evening;
        // a monitor without DDC/CI never returns in the morning: it is left out of the text
        let values: Vec<Option<i32>> =
            self.monitors.iter().filter(|m| !(m.error.is_some() && m.brightness.is_none())).map(|m| morning_target(&self.state, &m.info.id)).collect();
        let mut morning = i18n::morning_text(self.lang, v.morning_min, &values);
        if short {
            morning = i18n::morning_short(self.lang, &morning);
        }
        if v.enabled && self.state.day.is_some() {
            return self.tf(T::EveningNow, &[&morning]);
        }
        self.tf(if short { T::EveningPlanShort } else { T::EveningPlan }, &[&time_text(v.from_min), &self.pct(v.target), &morning])
    }

    // --- night light (night_light.rs) ---

    fn night_state(&self) -> NightState {
        self.state.night.unwrap_or_default()
    }

    /// What night light should do right now by the plan (manual state, automatic in the evening).
    fn night_target(&self) -> NightTarget {
        night_plan(local_time_s(), &self.settings.evening, &self.settings.night, &self.night_state())
    }

    fn night_on(&self) -> bool {
        self.night_target().k < K_NORMAL as f32
    }

    /// Writes the temperature to the monitors. During a drag at most once per 33 ms (about 30 per second): earlier values are
    /// coalesced, the last one wins and the T_NIGHT timer writes it. `immediate` = write now, even the same value (after a monitor
    /// change, wake-up, end of drag).
    fn apply_temperature(&mut self, k: i32, immediate: bool) {
        if !immediate && k == self.night_light.k && self.night_pending.is_none() {
            return;
        }
        let t = now_ms();
        let o = t.saturating_sub(self.night_write_ms);
        if !immediate && o < NIGHT_MS {
            if self.night_pending.is_none() {
                unsafe { SetTimer(self.main_part, T_NIGHT, (NIGHT_MS - o) as u32, null()) };
            }
            self.night_pending = Some(k);
            return;
        }
        if self.night_pending.take().is_some() {
            unsafe { KillTimer(self.main_part, T_NIGHT) };
        }
        self.night_write_ms = t;
        let limited = (self.night_light.limited_to(), self.night_light.refused());
        for r in self.night_light.set(k) {
            logfile::write(&r);
        }
        if (self.night_light.limited_to(), self.night_light.refused()) != limited {
            self.redraw_panel();
        }
    }

    /// Night light plan (plan timer, start, wake-up, settings change). Returns whether a fade runs (1 s timer).
    fn night_tick(&mut self) -> bool {
        if self.night_light.locked {
            return false; // after WM_ENDSESSION or sign-out the colours are locked to normal
        }
        let c = self.night_target();
        // during a drag while on, the drag writes; turning off (hotkey) applies at once
        let Some(k) = temperature_to_write(c.k, self.dragging == Some(Element::Temperature) || self.temp_dragging) else {
            return false;
        };
        let before = self.night_light.k;
        if k != before {
            self.apply_temperature(k, true);
            if (before >= K_NORMAL) != (k >= K_NORMAL) {
                let manual = self.night_state().manual.is_some_and(|_| self.night_state().until.is_none_or(|d| local_time_s() < d));
                let reason = if manual {
                    "manual"
                } else if k < K_NORMAL {
                    "automatic in the evening"
                } else {
                    "automatic in the morning"
                };
                logfile::write(&if k < K_NORMAL {
                    format!("night light on ({reason}), target {} K", self.settings.night.k)
                } else {
                    format!("night light off ({reason}), colours back to normal")
                });
                self.redraw_panel();
                self.redraw_settings();
            }
        } else if k < K_NORMAL && !c.fade && self.is_normal() && now_ms().saturating_sub(self.check_ms) >= 25_000 {
            // Windows often resets the ramp after wake-up, unlock or a mode change: compare and set again
            self.check_ms = now_ms();
            for r in self.night_light.check() {
                logfile::write(&r);
            }
        }
        c.fade
    }

    /// Switch in the panel or a hotkey: manual on or off (until the next boundary of the automatic mode).
    fn toggle_night(&mut self) {
        let t = local_time_s();
        let on = !self.night_on();
        let mut s = self.night_state();
        manual_night(t, &self.settings.evening, &self.settings.night, &mut s, on);
        self.state.night = Some(s);
        self.save_state();
        self.night_tick();
        self.redraw_panel();
        self.redraw_settings();
    }

    /// The "night light automatic in the evening" switch in the settings: the manual state is cleared, automatic applies.
    fn toggle_night_auto(&mut self) {
        self.settings.night.auto = !self.settings.night.auto;
        self.state.night = Some(NightState::default());
        logfile::write(&format!("night light automatic in the evening: {}", if self.settings.night.auto { "on" } else { "off" }));
        self.save_config();
        self.save_state();
        self.night_tick();
        self.redraw_panel();
        self.redraw_settings();
    }

    /// Temperature change with a slider (panel or settings). In the panel a drag turns night light on (manually).
    fn change_temperature(&mut self, k: i32, enable: bool) {
        if k == self.settings.night.k && (!enable || self.night_on()) {
            return;
        }
        self.settings.night.k = k;
        if enable && !self.night_on() {
            let mut s = self.night_state();
            manual_night(local_time_s(), &self.settings.evening, &self.settings.night, &mut s, true);
            self.state.night = Some(s);
            logfile::write("night light on (manual, temperature slider)");
            self.redraw_panel();
        }
        if self.night_on() {
            let c = night_light::round_k(self.night_target().k);
            self.apply_temperature(c, false);
        }
    }

    /// End of a temperature drag: the last value right away, save and write to the log.
    fn end_temperature_drag(&mut self) {
        // the plan target (turned off by a hotkey during the drag = normal), not the raw pending value
        let k = temperature_to_write(self.night_target().k, false).unwrap_or(night_light::K_NORMAL);
        if self.night_pending.is_some() || k != self.night_light.k {
            self.apply_temperature(k, true);
        }
        logfile::write(&format!("night light: temperature {} K", self.settings.night.k));
        self.save_config();
        self.save_state();
        self.redraw_panel();
        self.redraw_settings();
    }

    /// Second text of the night light row (and whether it is an error): Windows limit, Magnifier, until or since when.
    fn night_label(&self) -> (String, bool) {
        // a monitor whose ramp cannot be read gets no night light (its original could not be put back)
        let refused = self.night_light.refused();
        if !refused.is_empty() {
            return (self.tf(T::NightRefused, &[&refused.join(", ")]), true);
        }
        if let Some(h) = self.night_light.limited_to() {
            return (self.tf(T::NightWindowsLimit, &[&h.to_string()]), true);
        }
        if let Some(l) = self.night_light.magnifier {
            // ramp down to the Windows limit, the rest via the Magnifier (which also shows on screenshots)
            return (if l < K_NORMAL { self.tf(T::NightBelowMagnifier, &[&l.to_string()]) } else { self.t(T::NightMagnifier).into() }, false);
        }
        let v = &self.settings.evening;
        let t = match (self.night_on(), self.settings.night.auto) {
            (true, true) => self.tf(T::NightUntil, &[&time_text(v.morning_min)]),
            (false, true) => self.tf(T::NightEveningFrom, &[&time_text(v.from_min)]),
            _ => String::new(),
        };
        (t, false)
    }

    /// Colours back to normal (app exit, sign-out): only if the app changed colours.
    fn restore_colors(&mut self, reason: &str) {
        if self.night_pending.take().is_some() {
            unsafe { KillTimer(self.main_part, T_NIGHT) };
        }
        let r = self.night_light.finish();
        if !r.is_empty() {
            logfile::write(&format!("colours back ({reason})"));
            for l in r {
                logfile::write(&l);
            }
        }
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
            // a turned off hotkey ("" in config.json) is not registered and is not a conflict
            self.hotkeys_ok[i] = s.is_none() || unsafe { RegisterHotKey(self.main_part, i as i32 + 1, s.mods, s.vk) } != 0;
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
                self.toggle_night();
                let on = self.night_on();
                logfile::write(&format!("night light {} by hotkey", if on { "on" } else { "off" }));
                self.osd_kind = Osd::Night(on.then_some(self.settings.night.k));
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
        // colours must not stay warm after the app exits
        self.restore_colors("app exit");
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
        let (t0, t1) = temp_band(n);
        if (t0..t1).contains(&y) && (TEMP_X0 - 12.0..TEMP_X1 + 12.0).contains(&x) {
            return Some(Element::Temperature);
        }
        if (yn - 4.0..yn + 44.0).contains(&y) && (1.0..PW - 1.0).contains(&x) {
            return Some(Element::Night);
        }
        let yp = footer_y(n);
        if (yp + 9.0..yp + 41.0).contains(&y) && (315.0..351.0).contains(&x) {
            return Some(Element::Gear);
        }
        None
    }

    /// Row under the cursor for the wheel over the panel (outside the monitor rows the main slider).
    fn wheel_row(&self, x: f32, y: f32) -> Element {
        for i in 0..self.monitors.len() {
            let y0 = monitor_y(i);
            if (y0..y0 + 52.0).contains(&y) && x >= 0.0 {
                return Element::Mon(i);
            }
        }
        Element::Main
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
            Some(Element::Temperature) => {
                let k = temp_from_x(x, TEMP_X0, TEMP_X1);
                let was = self.night_on();
                self.change_temperature(k, true);
                if was != self.night_on() {
                    // the switch and the caption are in the static layer
                    self.static_layer = None;
                    self.redraw_panel();
                } else {
                    self.redraw_band(temp_band(self.monitors.len()));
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
            Some(Element::Night) => self.redraw_band((night_y(n) - 6.0, night_y(n) + 46.0)),
            Some(Element::Temperature) => self.redraw_band(temp_band(n)),
            Some(Element::Gear) => self.redraw_band((footer_y(n), panel_height(n))),
            None => {}
        }
    }

    fn panel_message(&mut self, msg: u32, wp: WPARAM, lp: LPARAM, ef: &mut Vec<Effect>) -> Option<LRESULT> {
        let s = self.panel_scale.max(0.5);
        let (x, y) = ((lp & 0xFFFF) as i16 as f32 / s, ((lp >> 16) & 0xFFFF) as i16 as f32 / s);
        match msg {
            WM_LBUTTONDOWN => {
                match self.panel_element(x, y) {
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
                    Some(Element::Night) => {
                        self.toggle_night();
                        let on = self.night_on();
                        logfile::write(&format!("night light {} in the panel", if on { "on" } else { "off" }));
                    }
                    Some(Element::Temperature) => {
                        self.dragging = Some(Element::Temperature);
                        ef.push(Effect::Capture(self.panel));
                        self.drag(x);
                        self.redraw_element(Some(Element::Temperature));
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
                    if p == Element::Temperature {
                        self.end_temperature_drag();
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
                        if p == Element::Temperature {
                            self.end_temperature_drag();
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
                        Element::Mon(i) => self.step_one(i, step),
                        _ => self.step_all(step),
                    }
                }
                Some(0)
            }
            WM_KEYDOWN => {
                if wp == VK_ESCAPE {
                    ef.push(Effect::HidePanel);
                }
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
            "{s}|{w}x{h}|{:?}|{:?}|{hover:?}|{}|{}|{}|{:?}|{}|{:?}",
            self.lang,
            self.f,
            mon.join(";"),
            self.evening_label(),
            self.settings.evening.enabled,
            (self.settings.hotkeys[HK_ALL_UP], self.settings.hotkeys[HK_ALL_DOWN]),
            self.night_on(),
            self.night_label()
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
        if k.width(&ps.t12, &caption) > 250.0 && caption == self.evening_label_text(false) {
            caption = self.evening_label_text(true);
        }
        k.text(&ps.t12, f.text2, &caption, 49.0, yv + 20.0, 252.0, 16.0, DT_LEFT | DT_END_ELLIPSIS);
        switch(k, 303.0, yv + 8.0, self.settings.evening.enabled);
        // night light: title, caption (until when, Windows limit) and switch; the temperature slider is in the dynamic layer
        let yn = night_y(n);
        if self.hover == Some(Element::Night) {
            k.shape(5.0, yn - 4.0, PW - 10.0, 48.0, 4.0, f.above);
        }
        k.icon(&ps.ik16, f.text, GLYPH_NIGHT, 17.0, yn, 20.0, 40.0);
        let title = self.t(T::NightLight);
        k.text(&ps.t14, f.text, title, 49.0, yn, 150.0, 20.0, DT_LEFT);
        let (caption, error) = self.night_label();
        if !caption.is_empty() {
            let x = 49.0 + k.width(&ps.t14, title) + 8.0;
            k.text(&ps.t12, if error { f.error } else { f.text2 }, &caption, x, yn + 2.0, 295.0 - x, 18.0, DT_LEFT | DT_END_ELLIPSIS);
        }
        switch(k, 303.0, yn + 10.0, self.night_on());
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
        // night light temperature slider and the value "4000 K" (muted while the light is off)
        let cy = temp_cy(self.monitors.len());
        let temp_k = self.settings.night.k;
        let above = self.hover == Some(Element::Temperature) || self.dragging == Some(Element::Temperature);
        let on = self.night_on();
        if on {
            self.slider(k, TEMP_X0, TEMP_X1, cy, Some(temp_percent(temp_k)), false, above);
        } else {
            // night light off: the slider is muted (like a switch that is off), dragging turns it on
            let cx = TEMP_X0 + (TEMP_X1 - TEMP_X0) * temp_percent(temp_k) as f32 / 100.0;
            k.shape(TEMP_X0, cy - 2.0, TEMP_X1 - TEMP_X0, 4.0, 2.0, f.trace);
            k.circle(cx, cy, 10.0, f.thumb_border);
            k.circle(cx, cy, 9.0, f.thumb);
            k.circle(cx, cy, if above { 7.0 } else { 6.0 }, f.off);
        }
        let c = if on { f.text } else { f.text2 };
        k.text(&ps.t12, c, &self.tf(T::Kelvin, &[&temp_k.to_string()]), TEMP_X1 + 14.0, cy - 9.0, 295.0 - TEMP_X1 - 14.0, 18.0, DT_LEFT);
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
        let (w, h) = ((220.0 * s).round() as i32, (48.0 * s).round() as i32);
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
        k.fill(0.0, 0.0, 220.0, 48.0, f.surface);
        match self.osd_kind {
            Osd::Evening(on) => {
                k.icon(&ps.ik16, f.text, GLYPH_MOON, 16.0, 14.0, 20.0, 20.0);
                k.text(&ps.t14, f.text, self.t(if on { T::OsdEveningOn } else { T::OsdEveningOff }), 48.0, 14.0, 160.0, 20.0, DT_LEFT);
            }
            Osd::Night(kv) => {
                k.icon(&ps.ik16, f.text, GLYPH_NIGHT, 16.0, 14.0, 20.0, 20.0);
                let t = kv.map(|v| self.tf(T::OsdNight, &[&v.to_string()])).unwrap_or_else(|| self.t(T::OsdNightOff).into());
                k.text(&ps.t14, f.text, &t, 48.0, 14.0, 160.0, 20.0, DT_LEFT);
            }
            kind => {
                let v = match kind {
                    Osd::One(i) => self.monitors.get(i).and_then(|m| m.brightness),
                    _ => self.main_value(),
                };
                if let Osd::One(i) = kind {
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

    /// Night light temperature slider in the settings: x0, x1 (the value "4000 K" to its right).
    fn slider_temp(&self) -> (f32, f32) {
        let r = self.settings_width() - 28.0 - 16.0;
        // left edge like the "to" slider in the From tab (aligned below each other), room for "4000 K" on the right
        (r - 214.0, r - 74.0)
    }

    fn set_temp(&mut self, x: f32) {
        let (x0, x1) = self.slider_temp();
        let k = temp_from_x(x, x0, x1);
        if k != self.settings.night.k {
            self.change_temperature(k, false);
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

    fn settings_key(&mut self, vk: u32, ef: &mut Vec<Effect>) {
        let Some(idx) = self.recording else {
            if vk as usize == VK_ESCAPE {
                unsafe { PostMessageW(self.settings_window, WM_CLOSE, 0, 0) };
            }
            return;
        };
        let _ = ef;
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
        self.save_config();
        self.redraw_settings();
    }

    fn settings_message(&mut self, msg: u32, wp: WPARAM, lp: LPARAM, ef: &mut Vec<Effect>) -> Option<LRESULT> {
        let s = self.settings_scale();
        let (x, y) = ((lp & 0xFFFF) as i16 as f32 / s, ((lp >> 16) & 0xFFFF) as i16 as f32 / s);
        match msg {
            WM_LBUTTONDOWN => {
                if self.recording.is_some() {
                    self.stop_recording();
                }
                let Some(tab) = self.settings_tab(x, y) else { return Some(0) };
                let r = self.settings_width() - 28.0 - 16.0;
                let window = self.settings_window;
                let under = |px: f32, py: f32| {
                    let mut point = POINT { x: (px * s) as i32, y: (py * s) as i32 };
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
                    Tab::NightAuto => self.toggle_night_auto(),
                    Tab::Temperature => {
                        let (x0, x1) = self.slider_temp();
                        if x >= x0 - 12.0 && x <= x1 + 12.0 {
                            self.temp_dragging = true;
                            ef.push(Effect::Capture(self.settings_window));
                            self.set_temp(x);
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
                } else if self.temp_dragging {
                    self.set_temp(x);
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
                if self.temp_dragging {
                    self.set_temp(x);
                    self.temp_dragging = false;
                    ef.push(Effect::Release);
                    self.end_temperature_drag();
                    self.tick();
                }
                Some(0)
            }
            WM_CAPTURECHANGED => {
                if self.drag_to && lp != self.settings_window {
                    self.drag_to = false;
                    self.save_config();
                }
                if self.temp_dragging && lp != self.settings_window {
                    self.temp_dragging = false;
                    self.end_temperature_drag();
                }
                Some(0)
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                self.settings_key(wp as u32, ef);
                Some(0)
            }
            WM_SYSCHAR | WM_CHAR | WM_SYSKEYUP => Some(0),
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
        k.fill(0.0, 0.0, w, SETTINGS_H.max(k.p.h as f32 / k.s), f.window);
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
        let v = &self.settings.evening;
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
                Tab::NightAuto => (
                    GLYPH_NIGHT,
                    self.t(T::NightAutoRow),
                    self.tf(T::NightAutoSub, &[&time_text(v.from_min), &v.fade_min.to_string(), &time_text(v.morning_min)]),
                    None,
                ),
                Tab::Temperature => (
                    "\u{E9CA}",
                    self.t(T::NightTempRow),
                    self.t(T::NightTempSub).into(),
                    self.night_light.limited_to().map(|h| self.tf(T::NightTempLimit, &[&h.to_string()])),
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
                Tab::Evening | Tab::NightAuto | Tab::Startup => {
                    let on = match kind {
                        Tab::Evening => self.settings.evening.enabled,
                        Tab::NightAuto => self.settings.night.auto,
                        _ => self.settings.start_with_windows,
                    };
                    k.text(&ps.t14, f.text, self.t(if on { T::On } else { T::Off }), r - 40.0 - 18.0 - 100.0, cy - 10.0, 100.0, 20.0, DT_RIGHT);
                    switch(k, r - 40.0, cy - 10.0, on);
                }
                Tab::Temperature => {
                    let (x0, x1) = self.slider_temp();
                    let temp_k = self.settings.night.k;
                    k.text(&ps.t14, f.text, &self.tf(T::Kelvin, &[&temp_k.to_string()]), r - 64.0, cy - 10.0, 64.0, 20.0, DT_RIGHT);
                    self.slider(k, x0, x1, cy, Some(temp_percent(temp_k)), false, self.temp_dragging);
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
                }
            }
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
                    self.draw_panel_static(&K { p: st, s, f: self.f, ps: &self.fonts[ip].1 });
                }
            }
        }
        let Some(p) = self.canvas[kind].as_ref() else { return };
        p.set_clip(Some(clip));
        let k = K { p, s, f: self.f, ps: &self.fonts[ip].1 };
        match kind {
            0 => {
                match &self.static_layer {
                    Some((_, st)) => p.copy_from(st, clip),
                    None => self.draw_panel_static(&k),
                }
                self.draw_panel_dynamic(&k);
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
                    T_NIGHT => {
                        unsafe { KillTimer(self.main_part, T_NIGHT) };
                        if let Some(k) = self.night_pending.take() {
                            self.apply_temperature(k, true);
                        }
                    }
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
                    self.save_state();
                    // sign-out or Windows shutdown: colours to normal (the process may end without WM_CLOSE)
                    self.restore_colors("end of the Windows session");
                }
                Some(0)
            }
            WM_WTSSESSION_CHANGE => {
                match wp {
                    // unlock: Windows may have reset the ramp; with night light on compare and set again
                    WTS_SESSION_UNLOCK => {
                        if self.night_light.k < night_light::K_NORMAL {
                            for r in self.night_light.check() {
                                logfile::write(&r);
                            }
                        }
                    }
                    WTS_SESSION_LOGOFF => self.restore_colors("sign-out"),
                    _ => {}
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

fn switch(k: &K, x: f32, y: f32, on: bool) {
    if on {
        k.shape(x, y, 40.0, 20.0, 10.0, k.f.accent);
        k.circle(x + 30.0, y + 10.0, 6.0, k.f.on_accent);
    } else {
        k.outline(x, y, 40.0, 20.0, 10.0, k.f.off);
        k.circle(x + 10.0, y + 10.0, 6.0, k.f.off);
    }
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
                    if drag_values == Some(Element::Temperature) {
                        a.end_temperature_drag();
                    }
                    let was_dragging = drag_values.is_some();
                    a.hover = None;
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
                        Mode::Snapshot { scene: Scene::Osd, .. } => a.osd,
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
        let mut r = RECT { left: 0, top: 0, right: (SETTINGS_W * s).round() as i32, bottom: (SETTINGS_H * s).round() as i32 };
        AdjustWindowRectExForDpi(&mut r, style, 0, 0, dpi);
        let (w, h) = (r.right - r.left, r.bottom - r.top);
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
            if let Some(k) = frame.and_then(|f| f.night_k) {
                n.night.k = k;
            }
            (n, None, None, EveningState::default())
        };
        let lang = v.lang.unwrap_or_else(|| i18n::resolve(&settings.language));
        if !is_normal {
            state = EveningState::default();
        }
        let dark = v.dark.unwrap_or_else(|| !light_theme());
        let f = night_light(dark);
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
            // test modes never change monitor colours
            night_light: ColorController::new(
                if uses_real_gamma(&v.mode) { Box::new(night_light::WinGamma::default()) } else { Box::new(night_light::NoGamma::default()) },
                &[],
            ),
            night_pending: None,
            night_write_ms: 0,
            check_ms: 0,
            temp_dragging: false,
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
                // colours: the ramps are only read (a calibration stays; only a left-over night ramp of this app goes
                // back to normal), then by the night light plan (tick)
                for r in a.night_light.start() {
                    logfile::write(&r);
                }
                night_light::install_crash_guard();
                session_notifications(a.main_part, true);
                a.add_tray_icon();
                a.register_hotkeys();
            } else {
                // demo: day levels of the made-up monitors with DDC/CI for the panel and the settings
                a.state.day_levels = demo::day_levels(demo::get());
                // night light by --night or the frame (on manually), otherwise off; NoGamma changes nothing
                let frame_night = demo::get().frame.and_then(|k| demo::frame(k).night_k).is_some();
                a.state.night = Some(NightState { manual: Some(v.night || frame_night), until: None });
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
                    Scene::Panel => run_effects(Effect::ShowPanel),
                    Scene::Settings => open_settings(),
                    Scene::Osd => run_effects(Effect::Osd),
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

    /// --demo and the snapshot modes never get the real colour ramp and never a path to the settings, even with --config.
    #[test]
    fn test_modes_get_no_gamma_and_no_config_path() {
        let file = Path::new("settings-test.json");
        let modes = [
            Mode::Demo,
            Mode::Snapshot { path: PathBuf::from("a.png"), scene: Scene::Panel },
            Mode::Snapshot { path: PathBuf::from("b.png"), scene: Scene::Settings },
            Mode::Snapshot { path: PathBuf::from("c.png"), scene: Scene::Osd },
        ];
        for m in &modes {
            assert!(!uses_real_gamma(m), "{m:?}");
            assert_eq!(config_path_for(m, Some(file)), None, "{m:?}");
            assert_eq!(config_path_for(m, None), None, "{m:?}");
        }
        assert!(uses_real_gamma(&Mode::Normal));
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
        // panel: 3 monitors, height 404 (design) + night light row 40 + 12 = 456, rows of 52
        assert_eq!(panel_height(3), 456.0);
        assert_eq!(monitor_y(0), 122.0);
        assert_eq!(evening_y(3), 307.0);
        assert_eq!(night_y(3), 355.0);
        assert_eq!(footer_y(3), 407.0);
        // temperature slider: ends 2700 and 6400 K (6500 K = normal, the switch would not react), 4000 K at 34 %, in 100 K steps
        assert_eq!(temp_from_x(TEMP_X0 - 30.0, TEMP_X0, TEMP_X1), 2700);
        assert_eq!(temp_from_x(TEMP_X1 + 30.0, TEMP_X0, TEMP_X1), 6400);
        assert!(temp_from_x(TEMP_X1, TEMP_X0, TEMP_X1) < night_light::K_NORMAL);
        assert_eq!(temp_percent(4000), 34);
        assert_eq!(temp_from_x(TEMP_X0 + (TEMP_X1 - TEMP_X0) * 0.34, TEMP_X0, TEMP_X1), 4000);
        assert!(temp_band(3).1 <= footer_y(3), "slider above the footer");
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
}
