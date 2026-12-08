// Pure logic without Win32 (all of it tested): main slider that keeps the differences, coalescing of writes
// to a monitor, order of replies from threads, the evening dimming plan, the wheel and dates.

/// Brightness from 0 % to 100 % (0 % really means 0 on the monitor, not a minimum of 10 %): sliders, the main
/// slider, hotkeys, the wheel and the evening target.
pub const MIN: i32 = 0;
pub const MAX: i32 = 100;
/// Default evening fade in minutes (setting `evening.fade_minutes`, 5 to 60).
pub const FADE_MIN: i32 = 20;
/// In the morning the pre-evening brightness comes back smoothly over 60 s.
pub const MORNING_S: i64 = 60;
/// Smallest gap between two writes to one monitor.
pub const WRITE_GAP_MS: u64 = 100;

pub fn clamp(v: i32) -> i32 {
    v.clamp(MIN, MAX)
}

/// Average rounded to a whole percent (value of the main slider).
pub fn average(h: &[i32]) -> i32 {
    if h.is_empty() {
        return 0;
    }
    let s: i64 = h.iter().map(|&v| v as i64).sum();
    (s as f64 / h.len() as f64).round() as i32
}

/// All monitors shifted by `delta` from the base, each clamped to 0 to 100.
pub fn shift(base: &[i32], delta: i32) -> Vec<i32> {
    base.iter().map(|&z| clamp(z + delta)).collect()
}

/// Shift range outside which nothing changes any more (at the lower end all are at 0, at the upper end all at 100).
pub fn shift_range(base: &[i32]) -> (i32, i32) {
    let mx = base.iter().copied().max().unwrap_or(MAX);
    let mn = base.iter().copied().min().unwrap_or(MIN);
    ((MIN - mx).min(0), (MAX - mn).max(0))
}

/// The shift at which the average of the clamped values is closest to the target; on a tie the smaller shift.
pub fn shift_for_average(base: &[i32], target: i32) -> i32 {
    let (a, b) = shift_range(base);
    // the end of the slider means all at the end (an average of 99.7 rounds to 100, but a monitor at 99 is not at the end)
    if target >= MAX {
        return b;
    }
    if target <= MIN {
        return a;
    }
    let (mut best, mut best_r) = (0i32, i32::MAX);
    for d in a..=b {
        let r = (average(&shift(base, d)) - target).abs();
        if r < best_r || (r == best_r && d.abs() < best.abs()) {
            best = d;
            best_r = r;
        }
    }
    best
}

/// Main slider: keeps a base (values at the last change of a single monitor or from outside) and a shift from it.
/// Repeated shifts back and forth do not destroy the differences, because it always counts from the base.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AllSlider {
    pub base: Vec<i32>,
    pub shift: i32,
}

impl AllSlider {
    pub fn new(h: &[i32]) -> AllSlider {
        AllSlider { base: h.to_vec(), shift: 0 }
    }
    pub fn values(&self) -> Vec<i32> {
        shift(&self.base, self.shift)
    }
    /// A step with the wheel or a hotkey (by `d` percent); at the end the shift does not pile up further.
    pub fn step(&mut self, d: i32) -> Vec<i32> {
        let (a, b) = shift_range(&self.base);
        self.shift = (self.shift + d).clamp(a, b);
        self.values()
    }
    /// Dragging the main slider to the value `target` (average).
    pub fn to_average(&mut self, target: i32) -> Vec<i32> {
        self.shift = shift_for_average(&self.base, clamp(target));
        self.values()
    }
}

/// Coalescing of writes to one monitor: only the last value waits, at most one write per 100 ms.
#[derive(Default, Debug)]
pub struct Coalescer {
    pending: Option<(u64, i32)>,
    last_ms: Option<u64>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Next {
    Nothing,
    Write(u64, i32),
    Wait(u64),
}

impl Coalescer {
    /// New requested value with its order; an older pending one is dropped.
    pub fn push(&mut self, order: u64, value: i32) {
        self.pending = Some((order, value));
    }
    pub fn pending(&self) -> bool {
        self.pending.is_some()
    }
    pub fn next(&mut self, now_ms: u64) -> Next {
        let Some((p, h)) = self.pending else { return Next::Nothing };
        if let Some(pz) = self.last_ms {
            let o = now_ms.saturating_sub(pz);
            if o < WRITE_GAP_MS {
                return Next::Wait(WRITE_GAP_MS - o);
            }
        }
        self.pending = None;
        self.last_ms = Some(now_ms);
        Next::Write(p, h)
    }
}

/// What the monitor thread should do now.
#[derive(Debug, PartialEq, Eq)]
pub enum WorkerAction {
    Write(u64, i32),
    Read(u64),
    /// A write is pending (100 ms gap): a read must wait until after it.
    Wait(u64),
    Nothing,
    End,
}

/// Decision of the monitor thread: a pending write always goes before a read (a read from before the write would be
/// taken by the UI as a newer state) and on stop the pending write is still sent.
pub fn next_action(z: &mut Coalescer, read: &mut Option<u64>, finish: bool, now_ms: u64) -> WorkerAction {
    match z.next(now_ms) {
        Next::Write(p, v) => WorkerAction::Write(p, v),
        Next::Wait(ms) => WorkerAction::Wait(ms),
        Next::Nothing if finish => WorkerAction::End,
        Next::Nothing => match read.take() {
            Some(p) => WorkerAction::Read(p),
            None => WorkerAction::Nothing,
        },
    }
}

/// A write is sent if the value differs or the last write failed (otherwise the same value is not repeated).
pub fn needs_write(brightness: Option<i32>, v: i32, write_failed: bool) -> bool {
    brightness != Some(v) || write_failed
}

/// A read brightness is a change from outside (another program, the monitor buttons) only if it differs from the confirmed
/// value by more than 1 % (rounding for a monitor range below 100) and the last write did not fail.
pub fn is_external_change(confirmed: Option<i32>, was_read: i32, write_failed: bool) -> bool {
    !write_failed && confirmed.is_some_and(|p| (p - was_read).abs() > 1)
}

/// After start and wake-up a DDC error counts as a known value only after this time (after waking up monitors do not
/// answer for a while; meanwhile the thread retries the read after 2, 5 and 15 s).
pub const ERROR_VALID_MS: u64 = 25_000;

/// Are the values of all monitors known (brightness, or an error after `ERROR_VALID_MS`) and does at least one have brightness?
/// `states`: (has brightness, has error) for each monitor.
pub fn values_known(states: &[(bool, bool)], since_load_ms: u64) -> bool {
    !states.is_empty() && states.iter().any(|s| s.0) && states.iter().all(|s| s.0 || (s.1 && since_load_ms >= ERROR_VALID_MS))
}

/// Longest wait for a fresh read before the evening or the morning return starts.
pub const READ_LIMIT_MS: u64 = 5_000;
/// A read request older than this is no longer "just before" and a new one is sent.
pub const READ_STALE_MS: u64 = 60_000;

#[derive(Debug, PartialEq, Eq)]
pub enum Freshness {
    /// Replies to the request arrived (or the limit passed): start.
    Done,
    /// The request is running, wait.
    Wait,
    /// No fresh request: request a read of all monitors.
    Request,
}

/// Fresh read before the evening starts: `request` is (first order of the request, time of the request), `replied` holds
/// for each monitor the highest order of an accepted read or read error.
pub fn fresh_read(request: Option<(u64, u64)>, replied: &[u64], now_ms: u64) -> Freshness {
    let Some((p0, t0)) = request else { return Freshness::Request };
    let age = now_ms.saturating_sub(t0);
    if age > READ_STALE_MS {
        return Freshness::Request;
    }
    if replied.iter().all(|&p| p >= p0) || age >= READ_LIMIT_MS {
        Freshness::Done
    } else {
        Freshness::Wait
    }
}

/// Slider value from position x (track and brightness 0 to 100).
pub fn value_from_x(x: f32, x0: f32, x1: f32) -> i32 {
    clamp((((x - x0) / (x1 - x0)) * 100.0).round() as i32)
}

/// Dragging a slider: a new value only if it changed (otherwise nothing is written or redrawn).
pub fn drag_change(old_one: i32, x: f32, x0: f32, x1: f32) -> Option<i32> {
    let v = value_from_x(x, x0, x1);
    (v != old_one).then_some(v)
}

/// A mouse hook that Windows silently removed: installed, but reported nothing for a long time while moving over the icon.
pub fn hook_is_dead(installed: bool, last_event_ms: u64, now_ms: u64) -> bool {
    installed && now_ms.saturating_sub(last_event_ms) > 2_000
}

/// Replies from a monitor thread: a read counts only if no write request came after its request
/// and if it is not older than an already accepted read (an old reply never overwrites a newer state).
#[derive(Default, Debug, Clone, Copy)]
pub struct Replies {
    pub last_write: u64,
    pub last_read: u64,
}

impl Replies {
    pub fn write_request(&mut self, p: u64) {
        self.last_write = self.last_write.max(p);
    }
    pub fn accept_read(&mut self, p: u64) -> bool {
        if p <= self.last_write || p <= self.last_read {
            return false;
        }
        self.last_read = p;
        true
    }
    /// A write error shows only if it belongs to the latest request.
    pub fn write_is_latest(&self, p: u64) -> bool {
        p >= self.last_write
    }
}

/// Wheel: vertical up is brighter; horizontal and fine touchpad scrolls (not a multiple of 120) are reversed,
/// as in other brightness tools. Fine scrolls add up to a whole notch.
#[derive(Default, Debug)]
pub struct Wheel {
    remainder: i32,
}

impl Wheel {
    /// Returns the number of steps (positive = brighter).
    pub fn add(&mut self, delta: i32, horizontal: bool) -> i32 {
        let touchpad = delta % 120 != 0;
        let z = if horizontal || touchpad { -1 } else { 1 };
        self.remainder += delta * z;
        let k = self.remainder / 120;
        self.remainder -= k * 120;
        k
    }
}

// --- Evening ---

#[derive(Clone, Debug, PartialEq)]
pub struct EveningSettings {
    pub enabled: bool,
    /// Start in minutes since midnight (20:30 = 1230).
    pub from_min: i32,
    /// Target of the main slider in %.
    pub target: i32,
    /// Morning in minutes since midnight (7:00 = 420).
    pub morning_min: i32,
    /// Length of the evening fade in minutes.
    pub fade_min: i32,
}

impl Default for EveningSettings {
    fn default() -> Self {
        EveningSettings { enabled: true, from_min: 20 * 60 + 30, target: 30, morning_min: 7 * 60, fade_min: FADE_MIN }
    }
}

impl EveningSettings {
    /// Fade length in seconds (at least one minute).
    pub fn fade_s(&self) -> i64 {
        self.fade_min.max(1) as i64 * 60
    }
}

/// Stored evening state (state file in the data folder), so that it survives a restart and sleep.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EveningState {
    /// Day (since 1. 1. 1970, local time) whose evening is running.
    pub day: Option<i64>,
    /// Pre-evening brightness by monitor ID.
    pub before_evening: Vec<(String, i32)>,
    /// A manual change during the evening: no brightness change until morning.
    pub manual: bool,
    /// First run during the evening: this evening is skipped.
    pub skip_tonight: Option<i64>,
    /// An evening that already ended or that the user turned off does not start again the same night.
    pub done_days: Option<i64>,
    /// Day (morning) brightness by monitor ID: the morning returns to it. It changes only in the settings; a missing monitor
    /// gets it during the day from the read brightness. Turning the evening on or a manual change in the evening do not overwrite it.
    pub day_levels: Vec<(String, i32)>,
    /// Night light (manual toggle and until when it applies); None = an old state file without night light.
    pub night: Option<NightState>,
}

/// What a monitor returns to in the morning: the stored day level, otherwise the pre-evening brightness.
pub fn morning_target(s: &EveningState, id: &str) -> Option<i32> {
    s.day_levels.iter().chain(&s.before_evening).find(|(i, _)| i == id).map(|p| clamp(p.1))
}

/// Fills in day levels for monitors that do not have one yet, only during the day (outside the evening window and when no evening runs):
/// evening or manually dimmed values would otherwise come back in the morning. Returns whether the state changed.
pub fn fill_day_levels(s: &mut EveningState, t: i64, n: &EveningSettings, values: &[(String, i32)]) -> bool {
    if s.day.is_some() || evening_at(t, n).is_some() {
        return false;
    }
    let mut change = false;
    for (id, v) in values {
        if !s.day_levels.iter().any(|(i, _)| i == id) {
            s.day_levels.push((id.clone(), clamp(*v)));
            change = true;
        }
    }
    change
}

/// Change of a day level in the settings.
pub fn set_day_level(s: &mut EveningState, id: &str, v: i32) {
    let v = clamp(v);
    match s.day_levels.iter_mut().find(|(i, _)| i == id) {
        Some(p) => p.1 = v,
        None => s.day_levels.push((id.to_string(), v)),
    }
}

// --- Click on the tray icon ---

/// Panel closed by focus loss less than this many ms ago: a click on the icon does not open it again (the same click
/// took its focus first).
pub const GUARD_MS: u64 = 300;

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum IconClick {
    Show,
    Hide,
    Nothing,
}

/// Toggling the panel by clicking the tray icon.
#[derive(Debug, Default, Clone, Copy)]
pub struct PanelToggle {
    hidden_by_focus: Option<u64>,
}

impl PanelToggle {
    /// The panel lost focus; `was_visible` = it just hid because of the focus loss (it was not hidden before).
    pub fn focus_lost(&mut self, was_visible: bool, now_ms: u64) {
        if was_visible {
            self.hidden_by_focus = Some(now_ms);
        }
    }
    /// Click on the icon: a visible panel hides, otherwise it shows, except for a click within 300 ms after closing by focus loss.
    pub fn click(&mut self, is_visible: bool, now_ms: u64) -> IconClick {
        if is_visible {
            self.hidden_by_focus = None;
            return IconClick::Hide;
        }
        match self.hidden_by_focus.take() {
            Some(t) if now_ms.saturating_sub(t) < GUARD_MS => IconClick::Nothing,
            _ => IconClick::Show,
        }
    }
}

// --- Panel position ---

/// Rectangle (left, top, right, bottom edge) in physical pixels.
pub type Rect = (i32, i32, i32, i32);

fn inside(a: Rect, b: Rect) -> bool {
    a.0 < a.2 && a.1 < a.3 && a.0 >= b.0 && a.1 >= b.1 && a.2 <= b.2 && a.3 <= b.3
}

/// Position of the panel `w` x `h` at the taskbar: above the icon, right edge of the panel at the right edge of the icon (never
/// past the right edge of the work area), `border` (12 px x scale) from the taskbar. If the icon is not on the taskbar (hidden under ^,
/// rectangle outside the taskbar) or its position cannot be found, the bottom right corner of the work area of the monitor with the taskbar. Never top left.
/// `icon` from Shell_NotifyIconGetRect, `tray` from GetWindowRect(Shell_TrayWnd), `worker` is rcWork of the monitor with the taskbar.
pub fn panel_position(icon: Option<Rect>, tray: Option<Rect>, worker: Rect, w: i32, h: i32, border: i32) -> (i32, i32) {
    let corner = (worker.2 - border - w, worker.3 - border - h);
    let (Some(i), Some(l)) = (icon, tray) else { return corner };
    if !inside(i, l) {
        return corner;
    }
    let (x, y) = if l.1 >= worker.3 - 1 {
        // taskbar at the bottom
        (i.2 - w, l.1.min(worker.3) - border - h)
    } else if l.3 <= worker.1 + 1 {
        (i.2 - w, l.3.max(worker.1) + border)
    } else if l.2 <= worker.0 + 1 {
        (l.2.max(worker.0) + border, i.3 - h)
    } else if l.0 >= worker.2 - 1 {
        (l.0.min(worker.2) - border - w, i.3 - h)
    } else {
        return corner;
    };
    // into the work area; on a too small area the bottom right corner wins
    (x.max(worker.0 + border).min(corner.0), y.max(worker.1 + border).min(corner.1))
}

/// Start and end of the evening of day `day` in seconds of local time since 1. 1. 1970.
pub fn evening_window(day: i64, n: &EveningSettings) -> (i64, i64) {
    let z = day * 86_400 + n.from_min as i64 * 60;
    let k = if n.morning_min > n.from_min { day * 86_400 } else { (day + 1) * 86_400 } + n.morning_min as i64 * 60;
    (z, k)
}

/// The day of the evening running at time `t` (after midnight it still belongs to the previous day).
pub fn evening_at(t: i64, n: &EveningSettings) -> Option<i64> {
    let today = t.div_euclid(86_400);
    [today, today - 1].into_iter().find(|&d| {
        let (z, k) = evening_window(d, n);
        t >= z && t < k
    })
}

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Step {
    /// Outside the evening, nothing happens.
    Nothing,
    /// The evening starts: store the pre-evening brightness and set the fade fraction.
    Start { day: i64, fraction: f32 },
    /// The evening runs: the target is `fraction` of the way from the pre-evening brightness to the evening one (1 = evening).
    Hold { fraction: f32 },
    /// The evening runs, but the user changed brightness manually: nothing until morning.
    Manual,
    /// Morning or turning off: restore the pre-evening brightness (`fraction` of the way back).
    Restore { fraction: f32 },
    /// The PC was off or asleep through the morning until the next evening: evening `day` continues with the brightness from before
    /// the previous evening, right away at the evening brightness (no brightening and no new fade).
    Carry { day: i64 },
}

fn fraction(t: i64, from: i64, duration: i64) -> f32 {
    ((t - from) as f32 / duration as f32).clamp(0.0, 1.0)
}

/// Evening plan: time, settings and the stored state give what brightness should do right now. After waking up or a restart
/// in the middle of the evening the target by time comes right away (no new fade).
pub fn plan(t: i64, n: &EveningSettings, s: &EveningState) -> Step {
    if let Some(d) = s.day {
        let (z, k) = evening_window(d, n);
        if !n.enabled || t < z {
            return Step::Restore { fraction: 1.0 };
        }
        if t >= k {
            // the morning passed without the app and the next evening is already running: do not brighten, continue in it
            if let Some(d2) = evening_at(t, n) {
                if d2 != d && s.skip_tonight != Some(d2) && s.done_days != Some(d2) {
                    return Step::Carry { day: d2 };
                }
            }
            return Step::Restore { fraction: fraction(t, k, MORNING_S) };
        }
        if s.manual {
            return Step::Manual;
        }
        return Step::Hold { fraction: fraction(t, z, n.fade_s()) };
    }
    if !n.enabled {
        return Step::Nothing;
    }
    match evening_at(t, n) {
        Some(d) if s.skip_tonight != Some(d) && s.done_days != Some(d) => Step::Start { day: d, fraction: fraction(t, evening_window(d, n).0, n.fade_s()) },
        _ => Step::Nothing,
    }
}

/// Manual brightness change (this app or another program). During the evening it stops it until morning; during the morning
/// return it ends the return at once (the user's choice applies, further steps are not written). Returns whether the state changed (needs saving).
pub fn manual_change(s: &mut EveningState, return_running: bool) -> bool {
    if s.day.is_none() {
        return false;
    }
    if return_running {
        s.done_days = s.day.take();
        s.before_evening.clear();
        s.manual = false;
        return true;
    }
    if s.manual {
        return false;
    }
    s.manual = true;
    true
}

/// Evening values: the pre-evening average goes down to the target, differences stay. The evening never brightens.
pub fn evening_values(before_evening: &[i32], target: i32, fraction: f32) -> Vec<i32> {
    let p0 = average(before_evening);
    if p0 <= target {
        return before_evening.to_vec();
    }
    let c = (p0 as f32 + (target - p0) as f32 * fraction.clamp(0.0, 1.0)).round() as i32;
    shift(before_evening, shift_for_average(before_evening, c))
}

/// Values at `fraction` of the way from `from` to `k`.
pub fn between(from: &[i32], k: &[i32], fraction: f32) -> Vec<i32> {
    from.iter().zip(k).map(|(&a, &b)| (a as f32 + (b - a) as f32 * fraction.clamp(0.0, 1.0)).round() as i32).collect()
}

/// Days since 1. 1. 1970 for a date (Gregorian calendar).
pub fn day_from_date(r: i32, m: u32, d: u32) -> i64 {
    let r = if m <= 2 { r - 1 } else { r } as i64;
    let era = r.div_euclid(400);
    let roe = r - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = roe * 365 + roe / 4 - roe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Time "HH:MM" from minutes since midnight.
pub fn time_text(min: i32) -> String {
    format!("{}:{:02}", min.div_euclid(60), min.rem_euclid(60))
}

// --- Night light (colour temperature, night_light.rs) ---

/// Normal: night light off (6500 K, linear ramp).
pub const K_NORMAL: i32 = 6500;
/// Coolest selectable night light temperature: 6500 K is normal (off), so the slider ends one step earlier,
/// otherwise turning night light on would do nothing and the switch would not react.
pub const K_NIGHT_MAX: i32 = 6400;

/// Night light temperature from the slider or settings, clamped to 2700 to 6400 K.
pub fn clamp_night_k(k: i32) -> i32 {
    k.clamp(2700, K_NIGHT_MAX)
}

/// Temperature to write outside a drag step (plan timer, end of drag, monitor change, wake-up, hotkey):
/// always the plan target in 10 K steps (off = normal), never an older `night_light.k` or the pending value of a coalesced write.
/// None = the temperature slider is being dragged and night light is on (the coalesced drag write writes); turning it off
/// with a hotkey during a drag applies at once.
pub fn temperature_to_write(plan_k: f32, dragging: bool) -> Option<i32> {
    if dragging && plan_k < K_NORMAL as f32 {
        return None;
    }
    Some(((plan_k / 10.0).round() as i32 * 10).clamp(2700, K_NORMAL))
}

/// Night light settings (settings file): automatic in the evening and the temperature (the same as the slider in the panel).
#[derive(Clone, Debug, PartialEq)]
pub struct NightSettings {
    pub auto: bool,
    pub k: i32,
}

impl Default for NightSettings {
    fn default() -> Self {
        NightSettings { auto: true, k: 4000 }
    }
}

/// Night light state in the state file: manual on or off and until when it applies (seconds of local time; None =
/// permanently, when the automatic mode is off).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NightState {
    pub manual: Option<bool>,
    pub until: Option<i64>,
}

/// What night light should do right now: temperature (6500 = off) and whether a smooth fade runs (1 s timer).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NightTarget {
    pub k: f32,
    pub fade: bool,
}

/// Next boundary of the automatic mode after time `t`: during the evening the morning, otherwise the start of the next evening.
pub fn night_boundary(t: i64, v: &EveningSettings) -> i64 {
    if let Some(d) = evening_at(t, v) {
        return evening_window(d, v).1;
    }
    let today = t.div_euclid(86_400);
    [today, today + 1].into_iter().map(|d| evening_window(d, v).0).find(|&z| z > t).unwrap_or(t + 86_400)
}

fn mix_k(from: i32, k: i32, p: f32) -> f32 {
    from as f32 + (k - from) as f32 * p.clamp(0.0, 1.0)
}

/// Night light plan. A manual on or off applies until the next boundary of the automatic mode (during the evening until morning,
/// during the day until evening), without the automatic mode permanently. Automatic: from the start of the evening (the same time as the evening dimming)
/// smoothly over 20 minutes from 6500 K to the temperature, in the morning back to 6500 K in 60 s. After waking up or a restart in the middle of the evening
/// the temperature by time right away. If the manual state at the boundary already matches the automatic mode (on before evening, off until morning),
/// the fade does not start from the wrong end.
pub fn night_plan(t: i64, v: &EveningSettings, n: &NightSettings, s: &NightState) -> NightTarget {
    let k = clamp_night_k(n.k);
    let stay = |k: i32| NightTarget { k: k as f32, fade: false };
    if let Some(z) = s.manual {
        if s.until.is_none_or(|d| t < d) {
            return stay(if z { k } else { K_NORMAL });
        }
    }
    if !n.auto {
        return stay(K_NORMAL);
    }
    // a manual state that expired exactly at boundary `h`
    let manual_to = |h: i64| s.manual.filter(|_| s.until == Some(h));
    if let Some(d) = evening_at(t, v) {
        let z = evening_window(d, v).0;
        let from = if manual_to(z) == Some(true) { k } else { K_NORMAL };
        let p = fraction(t, z, v.fade_s());
        return NightTarget { k: mix_k(from, k, p), fade: p < 1.0 && from != k };
    }
    let today = t.div_euclid(86_400);
    for d in [today, today - 1] {
        let r = evening_window(d, v).1;
        if t >= r && t < r + MORNING_S {
            let from = if manual_to(r) == Some(false) { K_NORMAL } else { k };
            let p = fraction(t, r, MORNING_S);
            return NightTarget { k: mix_k(from, K_NORMAL, p), fade: p < 1.0 && from != K_NORMAL };
        }
    }
    stay(K_NORMAL)
}

/// Manual toggle (switch in the panel, hotkey, temperature drag): `enable` applies until the next boundary of the automatic mode,
/// without the automatic mode permanently.
pub fn manual_night(t: i64, v: &EveningSettings, n: &NightSettings, s: &mut NightState, enable: bool) {
    s.manual = Some(enable);
    s.until = n.auto.then(|| night_boundary(t, v));
}

/// Night light state after start: a state file without night light (first run of this version or a new file)
/// during the evening skips this evening (colours must not change suddenly while someone sits at the PC); a manual on works.
pub fn initial_night(s: Option<NightState>, t: i64, v: &EveningSettings) -> NightState {
    match s {
        Some(s) => s,
        None => match evening_at(t, v) {
            Some(d) => NightState { manual: Some(false), until: Some(evening_window(d, v).1) },
            None => NightState::default(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TODAY: [i32; 3] = [57, 66, 76];

    #[test]
    fn main_slider_keeps_differences() {
        let mut s = AllSlider::new(&TODAY);
        assert_eq!(average(&s.values()), 66);
        assert_eq!(s.step(5), vec![62, 71, 81]);
        assert_eq!(s.step(-10), vec![52, 61, 71]);
        assert_eq!(s.to_average(30), vec![21, 30, 40]);
        assert_eq!(s.to_average(66), TODAY.to_vec());
    }

    #[test]
    fn clamp_0_to_100() {
        let mut s = AllSlider::new(&TODAY);
        assert_eq!(s.to_average(100), vec![100, 100, 100]);
        assert_eq!(s.to_average(0), vec![0, 0, 0], "the main slider down to 0%");
        assert_eq!(s.to_average(200), vec![100, 100, 100]);
        assert_eq!(s.to_average(-5), vec![0, 0, 0]);
        // 10 % is no longer the end: differences stay
        assert_eq!(s.to_average(10), vec![1, 10, 20]);
        // at the end a monitor stops, the others go on (differences are clamped at 0)
        assert_eq!(shift(&TODAY, 30), vec![87, 96, 100]);
        assert_eq!(shift(&TODAY, -50), vec![7, 16, 26]);
        assert_eq!(shift(&TODAY, -70), vec![0, 0, 6]);
        assert_eq!(clamp(5), 5);
        assert_eq!(clamp(0), 0);
        assert_eq!(clamp(-3), 0);
        assert_eq!(clamp(130), 100);
        // hotkey and wheel (step) down to 0 and back
        let mut s = AllSlider::new(&[5, 10, 20]);
        assert_eq!(s.step(-10), vec![0, 0, 10]);
        assert_eq!(s.step(-10), vec![0, 0, 0]);
        assert_eq!(s.step(-10), vec![0, 0, 0], "nothing below 0");
        assert_eq!(s.step(20), vec![5, 10, 20], "the shift does not pile up below the edge");
        // one monitor (monitor slider, hotkey for the monitor under the mouse)
        assert_eq!(clamp(3 - 10), 0);
        assert_eq!(value_from_x(47.0, 47.0, 313.0), 0, "the left edge of the slider is 0%");
    }

    #[test]
    fn round_trip_differences_stay() {
        let mut s = AllSlider::new(&TODAY);
        for _ in 0..30 {
            s.step(10);
        }
        assert_eq!(s.values(), vec![100, 100, 100]);
        // the shift does not pile up at the end: returning what was really added is enough
        for _ in 0..30 {
            s.step(-10);
        }
        assert_eq!(s.values(), vec![0, 0, 0]);
        s.to_average(66);
        assert_eq!(s.values(), TODAY.to_vec());
        // dragging the main slider back and forth
        for c in [90, 15, 100, 10, 55, 66] {
            s.to_average(c);
        }
        assert_eq!(s.values(), TODAY.to_vec());
        // a step back and forth across the end
        let mut s = AllSlider::new(&TODAY);
        s.step(30);
        assert_eq!(s.values(), vec![87, 96, 100]);
        s.step(-30);
        assert_eq!(s.values(), TODAY.to_vec());
    }

    #[test]
    fn coalescing_last_wins_100_ms() {
        let mut z = Coalescer::default();
        assert_eq!(z.next(0), Next::Nothing);
        z.push(1, 50);
        assert_eq!(z.next(1000), Next::Write(1, 50));
        for (i, h) in [51, 52, 53, 54].iter().enumerate() {
            z.push(2 + i as u64, *h);
        }
        assert_eq!(z.next(1040), Next::Wait(60));
        z.push(9, 60);
        assert_eq!(z.next(1099), Next::Wait(1));
        assert_eq!(z.next(1100), Next::Write(9, 60), "the last value wins");
        assert_eq!(z.next(1300), Next::Nothing);
    }

    #[test]
    fn old_reply_does_not_overwrite_newer_state() {
        // read 1, then write 2: the read came after the write, it is old
        let mut o = Replies::default();
        o.write_request(2);
        assert!(!o.accept_read(1));
        assert!(o.accept_read(3));
        // delayed replies in both orders
        let mut o = Replies::default();
        assert!(o.accept_read(5));
        assert!(!o.accept_read(4), "an older read after a newer one");
        let mut o = Replies::default();
        assert!(o.accept_read(4));
        assert!(o.accept_read(5));
        o.write_request(7);
        assert!(!o.write_is_latest(6));
        assert!(o.write_is_latest(7));
    }

    #[test]
    fn wheel_direction() {
        let mut k = Wheel::default();
        assert_eq!(k.add(120, false), 1, "vertical up is brighter");
        assert_eq!(k.add(-240, false), -2);
        assert_eq!(k.add(120, true), -1, "horizontal reversed");
        assert_eq!(k.add(40, false), 0, "a touchpad waits for a whole notch");
        assert_eq!(k.add(40, false), 0);
        assert_eq!(k.add(40, false), -1, "touchpad reversed");
    }

    const D: i64 = 20_794; // 7. 12. 2026

    fn t(day: i64, h: i64, m: i64) -> i64 {
        day * 86_400 + h * 3600 + m * 60
    }

    #[test]
    fn datum() {
        assert_eq!(day_from_date(1970, 1, 1), 0);
        assert_eq!(day_from_date(2026, 12, 7), D);
        assert_eq!(day_from_date(2024, 3, 1) - day_from_date(2024, 2, 28), 2);
        assert_eq!(time_text(1230), "20:30");
        assert_eq!(time_text(420), "7:00");
    }

    #[test]
    fn evening_before_start_middle_after() {
        let n = EveningSettings::default();
        let s = EveningState::default();
        assert_eq!(plan(t(D, 20, 29), &n, &s), Step::Nothing, "pred");
        assert_eq!(plan(t(D, 20, 30), &n, &s), Step::Start { day: D, fraction: 0.0 }, "start");
        let run_worker = EveningState { day: Some(D), before_evening: vec![("a".into(), 66)], ..Default::default() };
        assert_eq!(plan(t(D, 20, 40), &n, &run_worker), Step::Hold { fraction: 0.5 }, "middle of the fade");
        assert_eq!(plan(t(D, 20, 50), &n, &run_worker), Step::Hold { fraction: 1.0 }, "end of the fade");
        assert_eq!(plan(t(D, 23, 0), &n, &run_worker), Step::Hold { fraction: 1.0 }, "after the fade");
        // values: main 30 %, differences stay, smoothly
        assert_eq!(evening_values(&TODAY, 30, 0.0), TODAY.to_vec());
        assert_eq!(evening_values(&TODAY, 30, 0.5), vec![39, 48, 58]);
        assert_eq!(evening_values(&TODAY, 30, 1.0), vec![21, 30, 40]);
        assert_eq!(evening_values(&[20, 25, 30], 30, 1.0), vec![20, 25, 30], "the evening never brightens");
    }

    #[test]
    fn evening_over_midnight_and_morning() {
        let n = EveningSettings::default();
        let run_worker = EveningState { day: Some(D), ..Default::default() };
        assert_eq!(plan(t(D + 1, 0, 30), &n, &run_worker), Step::Hold { fraction: 1.0 }, "still evening after midnight");
        assert_eq!(plan(t(D + 1, 6, 59), &n, &run_worker), Step::Hold { fraction: 1.0 });
        assert_eq!(plan(t(D + 1, 7, 0), &n, &run_worker), Step::Restore { fraction: 0.0 }, "the morning return starts");
        assert_eq!(plan(t(D + 1, 7, 0) + 30, &n, &run_worker), Step::Restore { fraction: 0.5 });
        assert_eq!(plan(t(D + 1, 9, 0), &n, &run_worker), Step::Restore { fraction: 1.0 }, "the PC slept until 9:00: back at once");
        // no stored evening after midnight: the evening of the previous day starts (PC turned on at 1:00)
        assert_eq!(plan(t(D + 1, 1, 0), &n, &EveningState::default()), Step::Start { day: D, fraction: 1.0 });
        // a finished evening does not start again the same night; nothing in the morning
        let after = EveningState { done_days: Some(D), ..Default::default() };
        assert_eq!(plan(t(D + 1, 1, 0), &n, &after), Step::Nothing);
        assert_eq!(plan(t(D + 1, 12, 0), &n, &EveningState::default()), Step::Nothing);
        assert_eq!(between(&[21, 30, 40], &TODAY, 0.5), vec![39, 48, 58]);
    }

    #[test]
    fn wake_mid_evening() {
        let n = EveningSettings::default();
        // the PC fell asleep at 20:00 before the evening and wakes up at 22:00: evening brightness right away, no fade
        assert_eq!(plan(t(D, 22, 0), &n, &EveningState::default()), Step::Start { day: D, fraction: 1.0 });
        // fell asleep in the middle of the fade, wakes up at 21:30
        let run_worker = EveningState { day: Some(D), ..Default::default() };
        assert_eq!(plan(t(D, 21, 30), &n, &run_worker), Step::Hold { fraction: 1.0 });
    }

    #[test]
    fn manual_change_in_evening() {
        let n = EveningSettings::default();
        let s = EveningState { day: Some(D), manual: true, ..Default::default() };
        assert_eq!(plan(t(D, 21, 0), &n, &s), Step::Manual);
        assert_eq!(plan(t(D + 1, 3, 0), &n, &s), Step::Manual);
        assert_eq!(plan(t(D + 1, 7, 1), &n, &s), Step::Restore { fraction: 1.0 }, "in the morning the pre-evening brightness returns");
    }

    #[test]
    fn first_run_in_evening_skips() {
        let n = EveningSettings::default();
        // install at 23:30: this day's evening is skipped
        assert_eq!(evening_at(t(D, 23, 30), &n), Some(D));
        let s = EveningState { skip_tonight: evening_at(t(D, 23, 30), &n), ..Default::default() };
        assert_eq!(plan(t(D, 23, 31), &n, &s), Step::Nothing);
        assert_eq!(plan(t(D + 1, 2, 0), &n, &s), Step::Nothing);
        assert_eq!(plan(t(D + 1, 7, 0), &n, &s), Step::Nothing, "nothing in the morning, there was no evening");
        assert_eq!(plan(t(D + 1, 20, 30), &n, &s), Step::Start { day: D + 1, fraction: 0.0 }, "the next evening yes");
        assert_eq!(evening_at(t(D, 12, 0), &n), None);
    }

    /// A read does not overtake a pending write.
    #[test]
    fn read_after_pending_write() {
        let mut z = Coalescer::default();
        let mut c = None;
        z.push(1, 50);
        assert_eq!(next_action(&mut z, &mut c, false, 0), WorkerAction::Write(1, 50));
        z.push(2, 60);
        c = Some(3);
        assert_eq!(next_action(&mut z, &mut c, false, 20), WorkerAction::Wait(80), "the read waits for the write");
        assert_eq!(next_action(&mut z, &mut c, false, 100), WorkerAction::Write(2, 60));
        assert_eq!(next_action(&mut z, &mut c, false, 101), WorkerAction::Read(3));
        assert_eq!(next_action(&mut z, &mut c, false, 102), WorkerAction::Nothing);
        // on stop the pending write is still sent (after the gap), the read no longer
        z.push(4, 70);
        c = Some(5);
        assert_eq!(next_action(&mut z, &mut c, true, 150), WorkerAction::Wait(50));
        assert_eq!(next_action(&mut z, &mut c, true, 200), WorkerAction::Write(4, 70));
        assert_eq!(next_action(&mut z, &mut c, true, 201), WorkerAction::End);
    }

    /// The evening and the morning return start only after a fresh read (at most 5 s of waiting).
    #[test]
    fn evening_waits_for_fresh_read() {
        assert_eq!(fresh_read(None, &[5, 6], 0), Freshness::Request);
        assert_eq!(fresh_read(Some((10, 1000)), &[9, 12], 1500), Freshness::Wait, "a read older than the request");
        assert_eq!(fresh_read(Some((10, 1000)), &[10, 12], 1500), Freshness::Done);
        assert_eq!(fresh_read(Some((10, 1000)), &[9, 12], 6000), Freshness::Done, "limit 5 s");
        assert_eq!(fresh_read(Some((10, 1000)), &[10, 12], 70_000), Freshness::Request, "an old request");
    }

    /// A failed write is retried and is not taken as a manual change.
    #[test]
    fn write_error_and_external_change() {
        assert!(!is_external_change(Some(40), 76, true), "the write failed, the monitor stayed at 76");
        assert!(!is_external_change(Some(11), 12, false), "rounding");
        assert!(is_external_change(Some(40), 60, false));
        assert!(!is_external_change(None, 60, false), "first read");
        assert!(needs_write(Some(30), 30, true), "after a failed write of 30, 30 is sent again");
        assert!(!needs_write(Some(30), 30, false));
        assert!(needs_write(Some(30), 31, false));
    }

    /// An error after start or wake-up is not a known value right away.
    #[test]
    fn error_after_wake_is_not_known_at_once() {
        let st = [(true, false), (false, true), (true, false)];
        assert!(!values_known(&st, 4_000), "the monitor does not answer yet after waking up");
        assert!(values_known(&st, ERROR_VALID_MS));
        assert!(values_known(&[(true, false), (true, true)], 0));
        assert!(!values_known(&[(false, true)], 60_000), "at least one brightness");
        assert!(!values_known(&[], 60_000));
    }

    /// While dragging, redraw happens only when the value changes.
    #[test]
    fn drag_only_on_change() {
        let (x0, x1) = (47.0, 313.0);
        let mut v = value_from_x(150.0, x0, x1);
        let mut changes = 0;
        for i in 0..10 {
            if let Some(n) = drag_change(v, 150.0 + i as f32 * 0.2, x0, x1) {
                v = n;
                changes += 1;
            }
        }
        assert!(changes <= 1, "10 moves of 2 px: {changes} changes");
        assert_eq!(drag_change(0, x0 - 30.0, x0, x1), None, "below the edge it stays 0");
        assert_eq!(drag_change(10, x0 - 30.0, x0, x1), Some(0), "dragging down to 0%");
    }

    /// A PC turned on only during the next evening does not brighten.
    #[test]
    fn enabling_during_next_evening() {
        let n = EveningSettings::default();
        let s = EveningState { day: Some(D), before_evening: vec![("a".into(), 66)], ..Default::default() };
        assert_eq!(plan(t(D + 1, 21, 0), &n, &s), Step::Carry { day: D + 1 });
        assert_eq!(plan(t(D + 1, 20, 30), &n, &s), Step::Carry { day: D + 1 });
        assert_eq!(plan(t(D + 2, 1, 0), &n, &s), Step::Carry { day: D + 1 }, "after midnight too");
        assert_eq!(plan(t(D + 1, 12, 0), &n, &s), Step::Restore { fraction: 1.0 }, "returns during the day");
        let sel = EveningState { done_days: Some(D + 1), ..s.clone() };
        assert_eq!(plan(t(D + 1, 21, 0), &n, &sel), Step::Restore { fraction: 1.0 });
    }

    /// A hook that reports nothing for a long time is installed again.
    #[test]
    fn dead_hook() {
        assert!(!hook_is_dead(false, 0, 10_000));
        assert!(!hook_is_dead(true, 9_000, 10_000));
        assert!(hook_is_dead(true, 5_000, 10_000));
    }

    /// A manual change during the morning return ends it.
    #[test]
    fn manual_change_during_return() {
        let n = EveningSettings::default();
        let mut s = EveningState { day: Some(D), before_evening: vec![("a".into(), 66)], ..Default::default() };
        assert_eq!(plan(t(D + 1, 7, 0) + 20, &n, &s), Step::Restore { fraction: 20.0 / 60.0 });
        assert!(manual_change(&mut s, true));
        assert!(!matches!(plan(t(D + 1, 7, 0) + 21, &n, &s), Step::Restore { .. }), "no return after a manual change");
        assert_eq!(s.done_days, Some(D));
        // evening: manual until morning, saved only once
        let mut s = EveningState { day: Some(D), ..Default::default() };
        assert!(manual_change(&mut s, false));
        assert!(!manual_change(&mut s, false));
        assert_eq!(plan(t(D, 22, 0), &n, &s), Step::Manual);
        assert!(!manual_change(&mut EveningState::default(), false), "nothing outside the evening");
    }

    /// A restart after midnight with "skip_tonight": 20794 (first run on 7. 12. at 23:5x) does not dim.
    #[test]
    fn restart_after_midnight_with_skip_does_not_dim() {
        let n = EveningSettings::default();
        let s = EveningState { skip_tonight: Some(20_794), ..Default::default() };
        for (h, m) in [(0, 15), (0, 30), (3, 0), (6, 59), (7, 0), (12, 0)] {
            assert_eq!(plan(t(D + 1, h, m), &n, &s), Step::Nothing, "{h}:{m:02}");
        }
        assert_eq!(plan(t(D + 1, 20, 30), &n, &s), Step::Start { day: D + 1, fraction: 0.0 });
    }

    #[test]
    fn evening_off() {
        let mut n = EveningSettings::default();
        let run_worker = EveningState { day: Some(D), ..Default::default() };
        n.enabled = false;
        assert_eq!(plan(t(D, 21, 0), &n, &run_worker), Step::Restore { fraction: 1.0 }, "turning off returns the brightness at once");
        assert_eq!(plan(t(D, 21, 0), &n, &EveningState::default()), Step::Nothing);
        // morning time before the evening one (for example from 1:00 to 6:00)
        let n2 = EveningSettings { from_min: 60, morning_min: 360, ..Default::default() };
        assert_eq!(evening_window(D, &n2), (t(D, 1, 0), t(D, 6, 0)));
        assert_eq!(plan(t(D, 2, 0), &n2, &EveningState::default()), Step::Start { day: D, fraction: 1.0 });
    }

    #[test]
    fn evening_down_to_0() {
        assert_eq!(evening_values(&TODAY, 0, 1.0), vec![0, 0, 0], "evening target 0%");
        assert_eq!(evening_values(&TODAY, 0, 0.5), vec![24, 33, 43]);
        assert_eq!(evening_values(&TODAY, 5, 1.0), vec![0, 3, 13], "the differences are clipped at 0");
    }

    const L: &str = r"\\?\DISPLAY#DEM0001#5&1a2b3c4&0&UID1001#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
    const H: &str = r"\\?\DISPLAY#DEM0002#5&1a2b3c4&0&UID1002#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";
    const M: &str = r"\\?\DISPLAY#DEM0002#5&1a2b3c4&0&UID1003#{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}";

    fn par(v: [i32; 3]) -> Vec<(String, i32)> {
        vec![(L.into(), v[0]), (H.into(), v[1]), (M.into(), v[2])]
    }

    fn targets(s: &EveningState) -> Vec<Option<i32>> {
        [L, H, M].iter().map(|id| morning_target(s, id)).collect()
    }

    /// Evening turned on after midnight (pre-evening brightness 100/100/100, then a manual change) with day levels
    /// 40/60/80: at 7:00 in the morning 40/60/80 comes back, not 100.
    #[test]
    fn morning_after_midnight_evening_restores_day_levels() {
        let n = EveningSettings::default();
        let mut s = EveningState { day: Some(D), before_evening: par([100, 100, 100]), manual: true, day_levels: par([40, 60, 80]), ..Default::default() };
        assert_eq!(plan(t(D + 1, 1, 0), &n, &s), Step::Manual);
        // a manual change during the evening (this app or another program) does not overwrite the day levels
        assert!(!manual_change(&mut s, false));
        assert_eq!(s.day_levels, par([40, 60, 80]));
        // at night day levels are neither filled in nor changed
        assert!(!fill_day_levels(&mut s, t(D + 1, 3, 0), &n, &par([10, 10, 10])));
        assert_eq!(plan(t(D + 1, 7, 0), &n, &s), Step::Restore { fraction: 0.0 }, "the return starts at 7:00");
        assert_eq!(targets(&s), vec![Some(40), Some(60), Some(80)]);
        let target: Vec<i32> = targets(&s).into_iter().map(|c| c.unwrap()).collect();
        assert_eq!(between(&[50, 50, 50], &target, 0.5), vec![45, 55, 65]);
        assert_eq!(plan(t(D + 1, 7, 1), &n, &s), Step::Restore { fraction: 1.0 });
        assert_eq!(between(&[50, 50, 50], &target, 1.0), vec![40, 60, 80], "at 7:01 the target is 40/60/80");
        // after the return (tick clears day and before_evening) the day levels stay for the next evening
        s.done_days = s.day.take();
        s.before_evening.clear();
        assert_eq!(targets(&s), vec![Some(40), Some(60), Some(80)]);
    }

    /// Turning the evening on at 100 % brightness (or any other) does not store that brightness as the day level.
    #[test]
    fn enabling_evening_keeps_day_levels() {
        let n = EveningSettings::default();
        let mut s = EveningState { day_levels: par([57, 66, 76]), ..Default::default() };
        // turning the evening on after midnight: Start stores before_evening = current brightness
        assert_eq!(plan(t(D + 1, 0, 33), &n, &s), Step::Start { day: D, fraction: 1.0 });
        s.day = Some(D);
        s.before_evening = par([100, 100, 100]);
        assert!(!fill_day_levels(&mut s, t(D + 1, 0, 33), &n, &par([100, 100, 100])));
        assert_eq!(targets(&s), vec![Some(57), Some(66), Some(76)], "day levels in the morning, not 100");
        // without day levels (older state version) the pre-evening brightness applies
        let without = EveningState { day: Some(D), before_evening: par([60, 70, 80]), ..Default::default() };
        assert_eq!(targets(&without), vec![Some(60), Some(70), Some(80)]);
    }

    #[test]
    fn day_level_fill_and_change() {
        let n = EveningSettings::default();
        let mut s = EveningState::default();
        // during the day it fills in from the read brightness, only for a missing monitor
        assert!(fill_day_levels(&mut s, t(D, 12, 0), &n, &par([57, 66, 76])));
        assert!(!fill_day_levels(&mut s, t(D, 13, 0), &n, &par([90, 90, 90])), "a stored one is not overwritten during the day");
        assert_eq!(targets(&s), vec![Some(57), Some(66), Some(76)]);
        // not in the evening nor at night
        let mut s2 = EveningState::default();
        assert!(!fill_day_levels(&mut s2, t(D, 21, 0), &n, &par([20, 30, 40])));
        assert!(!fill_day_levels(&mut s2, t(D + 1, 6, 59), &n, &par([20, 30, 40])));
        assert!(s2.day_levels.is_empty());
        // settings: change of one monitor, clamping 0 to 100
        set_day_level(&mut s, M, 80);
        set_day_level(&mut s, L, -5);
        set_day_level(&mut s, H, 130);
        assert_eq!(targets(&s), vec![Some(0), Some(100), Some(80)]);
        set_day_level(&mut s, "new", 40);
        assert_eq!(morning_target(&s, "new"), Some(40));
        assert_eq!(morning_target(&s, "other"), None);
    }

    #[test]
    fn icon_click_toggles() {
        let mut p = PanelToggle::default();
        assert_eq!(p.click(false, 1_000), IconClick::Show, "show");
        assert_eq!(p.click(true, 3_000), IconClick::Hide, "hide");
        assert_eq!(p.click(false, 3_050), IconClick::Show, "show again (hidden by a click, not by focus)");
    }

    /// Order 1: a click on the taskbar first takes the panel's focus (it hides), then the click on the icon arrives.
    #[test]
    fn guard_300_ms_focus_before_click() {
        let mut p = PanelToggle::default();
        p.focus_lost(true, 10_000);
        assert_eq!(p.click(false, 10_299), IconClick::Nothing, "299 ms: the same click does not open the panel");
        assert_eq!(p.click(false, 10_400), IconClick::Show, "the next click does");
        let mut p = PanelToggle::default();
        p.focus_lost(true, 10_000);
        assert_eq!(p.click(false, 10_300), IconClick::Show, "300 ms: a new click");
        let mut p = PanelToggle::default();
        p.focus_lost(true, 10_000);
        assert_eq!(p.click(false, 10_000), IconClick::Nothing, "0 ms");
        // focus loss of a hidden panel (it was already hidden) writes nothing
        let mut p = PanelToggle::default();
        p.focus_lost(false, 10_000);
        assert_eq!(p.click(false, 10_100), IconClick::Show);
    }

    /// Order 2: the click on the icon arrives while the panel is still visible; the focus loss only after hiding.
    #[test]
    fn guard_300_ms_click_before_focus() {
        let mut p = PanelToggle::default();
        assert_eq!(p.click(true, 20_000), IconClick::Hide);
        p.focus_lost(false, 20_005);
        assert_eq!(p.click(false, 20_299), IconClick::Show, "hidden by a click: the next click shows it at once");
        // visible panel and an old focus loss: the click hides it and forgets the old time
        let mut p = PanelToggle::default();
        p.focus_lost(true, 30_000);
        assert_eq!(p.click(true, 30_100), IconClick::Hide);
        assert_eq!(p.click(false, 30_200), IconClick::Show);
    }

    // main monitor 2560 x 1440, taskbar at the bottom 48 px, app icon (2211, 1392) to (2243, 1440).
    const WORKER: Rect = (0, 0, 2560, 1392);
    const TRAY: Rect = (0, 1392, 2560, 1440);
    const ICON: Rect = (2211, 1392, 2243, 1440);

    fn bottom_right(p: (i32, i32), worker: Rect) -> bool {
        p.0 > (worker.0 + worker.2) / 2 && p.1 > (worker.1 + worker.3) / 2
    }

    #[test]
    fn position_above_icon_tray_bottom() {
        let p = panel_position(Some(ICON), Some(TRAY), WORKER, 360, 404, 12);
        assert_eq!(p, (2243 - 360, 1392 - 12 - 404), "right edge at the right edge of the icon, 12 px above the taskbar");
        assert!(bottom_right(p, WORKER));
        // icon at the right edge: the panel never goes past the right edge of the work area
        let p = panel_position(Some((2528, 1392, 2560, 1440)), Some(TRAY), WORKER, 360, 404, 12);
        assert_eq!(p, (2560 - 12 - 360, 976));
        // taskbar at the top
        let p = panel_position(Some((2211, 0, 2243, 48)), Some((0, 0, 2560, 48)), (0, 48, 2560, 1440), 360, 404, 12);
        assert_eq!(p, (1883, 60));
    }

    #[test]
    fn position_icon_hidden_or_error() {
        let corner = (2560 - 12 - 360, 1392 - 12 - 404);
        // icon under ^ : rectangle in the overflow above the taskbar
        assert_eq!(panel_position(Some((2300, 1300, 2332, 1340)), Some(TRAY), WORKER, 360, 404, 12), corner);
        // empty rectangle, Shell_NotifyIconGetRect error, taskbar not found
        assert_eq!(panel_position(Some((0, 0, 0, 0)), Some(TRAY), WORKER, 360, 404, 12), corner);
        assert_eq!(panel_position(None, Some(TRAY), WORKER, 360, 404, 12), corner);
        assert_eq!(panel_position(Some(ICON), None, WORKER, 360, 404, 12), corner);
        for p in [corner, panel_position(None, None, WORKER, 360, 404, 12)] {
            assert!(bottom_right(p, WORKER), "never top left: {p:?}");
        }
    }

    #[test]
    fn position_multi_monitor_and_dpi() {
        // taskbar on a monitor left of the main one (negative coordinates)
        let worker = (-2560, 0, 0, 1392);
        let tray = (-2560, 1392, 0, 1440);
        assert_eq!(panel_position(Some((-349, 1392, -317, 1440)), Some(tray), worker, 360, 404, 12), (-317 - 360, 976));
        assert_eq!(panel_position(None, Some(tray), worker, 360, 404, 12), (-372, 976), "corner of the monitor with the taskbar, not the main one");
        // monitor above the main one, taskbar on it
        let worker = (0, -1440, 2560, -48);
        let tray = (0, -48, 2560, 0);
        assert_eq!(panel_position(Some((2211, -48, 2243, 0)), Some(tray), worker, 360, 404, 12), (1883, -48 - 12 - 404));
        // scale 150 %: panel 540 x 606, border 18, taskbar 72
        let worker = (0, 0, 2560, 1368);
        let tray = (0, 1368, 2560, 1440);
        assert_eq!(panel_position(Some((2190, 1368, 2238, 1440)), Some(tray), worker, 540, 606, 18), (2238 - 540, 1368 - 18 - 606));
        assert_eq!(panel_position(None, Some(tray), worker, 540, 606, 18), (2560 - 18 - 540, 1368 - 18 - 606));
        // taskbar on the left and on the right
        assert_eq!(panel_position(Some((0, 1300, 48, 1332)), Some((0, 0, 48, 1440)), (48, 0, 2560, 1440), 360, 404, 12), (60, 1332 - 404));
        assert_eq!(panel_position(Some((2512, 1300, 2560, 1332)), Some((2512, 0, 2560, 1440)), (0, 0, 2512, 1440), 360, 404, 12), (2512 - 12 - 360, 928));
    }

    // --- night light ---

    fn nk(t: i64, s: &NightState) -> (i32, bool) {
        let c = night_plan(t, &EveningSettings::default(), &NightSettings::default(), s);
        (c.k.round() as i32, c.fade)
    }

    #[test]
    fn night_6500_switch_always_does_something() {
        // slider fully right or an old settings file with 6500 K: manual on and the evening must both be below normal
        let n = NightSettings { auto: true, k: 6500 };
        let s = NightState { manual: Some(true), until: None };
        assert!(night_plan(t(D, 12, 0), &EveningSettings::default(), &n, &s).k < K_NORMAL as f32);
        assert_eq!(night_plan(t(D, 12, 0), &EveningSettings::default(), &n, &s).k, 6400.0);
        let evening = night_plan(t(D, 23, 0), &EveningSettings::default(), &n, &NightState::default());
        assert!(evening.k < K_NORMAL as f32, "automatic in the evening");
        assert_eq!(clamp_night_k(6500), K_NIGHT_MAX);
        assert_eq!(clamp_night_k(2000), 2700);
    }

    #[test]
    fn night_write_always_follows_plan() {
        // a hotkey during a drag turns it off: normal right away, not the pending warm value and no skipping
        assert_eq!(temperature_to_write(6500.0, true), Some(K_NORMAL));
        // drag while on: the coalesced drag write writes
        assert_eq!(temperature_to_write(4200.0, true), None);
        // monitor change or end of drag: the plan target (newer value), not the older night_light.k
        assert_eq!(temperature_to_write(4200.0, false), Some(4200));
        // morning after waking up: the plan is normal, the night temperature is not written
        let morning = night_plan(t(D + 1, 9, 0), &EveningSettings::default(), &NightSettings::default(), &NightState::default());
        assert_eq!(temperature_to_write(morning.k, false), Some(K_NORMAL));
        // fade: in 10 K steps and clamped
        assert_eq!(temperature_to_write(4237.4, false), Some(4240));
        assert_eq!(temperature_to_write(9000.0, false), Some(K_NORMAL));
    }

    #[test]
    fn night_before_start_middle_after() {
        let s = NightState::default();
        assert_eq!(nk(t(D, 20, 29), &s), (6500, false), "pred");
        assert_eq!(nk(t(D, 20, 30), &s), (6500, true), "start");
        assert_eq!(nk(t(D, 20, 40), &s), (5250, true), "middle of the fade (20 minutes)");
        assert_eq!(nk(t(D, 20, 50), &s), (4000, false), "end of the fade");
        assert_eq!(nk(t(D, 23, 0), &s), (4000, false), "po");
    }

    #[test]
    fn night_over_midnight_and_morning() {
        let s = NightState::default();
        assert_eq!(nk(t(D + 1, 0, 30), &s), (4000, false), "after midnight");
        assert_eq!(nk(t(D + 1, 6, 59), &s), (4000, false));
        assert_eq!(nk(t(D + 1, 7, 0), &s), (4000, true), "the morning return starts");
        assert_eq!(nk(t(D + 1, 7, 0) + 30, &s), (5250, true), "za 60 s");
        assert_eq!(nk(t(D + 1, 7, 1), &s), (6500, false), "off in the morning");
        assert_eq!(nk(t(D + 1, 12, 0), &s), (6500, false));
        assert_eq!(nk(t(D + 1, 9, 0), &s), (6500, false), "the PC slept until 9:00: normal at once");
    }

    #[test]
    fn night_wake_mid_evening() {
        // the PC fell asleep before the evening and wakes up at 22:00: the temperature right away, no fade
        assert_eq!(nk(t(D, 22, 0), &NightState::default()), (4000, false));
        // app restart in the middle of the fade: continues by time
        assert_eq!(nk(t(D, 20, 35), &NightState::default()), (5875, true));
    }

    #[test]
    fn night_manual_in_evening_lasts_until_morning() {
        let v = EveningSettings::default();
        let n = NightSettings::default();
        // turned off at 21:00: off until morning, no fade in the morning (does not start from 4000 K)
        let mut s = NightState::default();
        manual_night(t(D, 21, 0), &v, &n, &mut s, false);
        assert_eq!(s.until, Some(t(D + 1, 7, 0)));
        assert_eq!(nk(t(D, 21, 0), &s), (6500, false));
        assert_eq!(nk(t(D + 1, 3, 0), &s), (6500, false));
        assert_eq!(nk(t(D + 1, 7, 0) + 30, &s), (6500, false), "no jump to warm in the morning");
        assert_eq!(nk(t(D + 1, 20, 40), &s), (5250, true), "automatic again the next evening");
        // turned on manually during the day at 15:00: applies until evening, the evening continues without a fade, the morning turns it off
        let mut s = NightState::default();
        manual_night(t(D, 15, 0), &v, &n, &mut s, true);
        assert_eq!(s.until, Some(t(D, 20, 30)));
        assert_eq!(nk(t(D, 15, 0), &s), (4000, false));
        assert_eq!(nk(t(D, 20, 30), &s), (4000, false), "no jump to 6500 K");
        assert_eq!(nk(t(D, 20, 40), &s), (4000, false));
        assert_eq!(nk(t(D + 1, 7, 0) + 30, &s), (5250, true));
        // turned off manually during the day: the evening turns it on anyway
        let mut s = NightState::default();
        manual_night(t(D, 15, 0), &v, &n, &mut s, false);
        assert_eq!(nk(t(D, 20, 40), &s), (5250, true));
        // turned on manually at night (for example after a skipped evening): until morning, the morning turns it off smoothly
        let mut s = NightState { manual: Some(false), until: Some(t(D + 1, 7, 0)) };
        manual_night(t(D + 1, 1, 0), &v, &n, &mut s, true);
        assert_eq!(nk(t(D + 1, 1, 0), &s), (4000, false));
        assert_eq!(nk(t(D + 1, 7, 0) + 30, &s), (5250, true));
    }

    #[test]
    fn night_auto_off() {
        let v = EveningSettings::default();
        let n = NightSettings { auto: false, k: 3400 };
        let plan_k = |t: i64, s: &NightState| night_plan(t, &v, &n, s).k.round() as i32;
        assert_eq!(plan_k(t(D, 22, 0), &NightState::default()), 6500, "nothing in the evening");
        // manual on without the automatic mode applies permanently (also in the morning and during the day)
        let mut s = NightState::default();
        manual_night(t(D, 22, 0), &v, &n, &mut s, true);
        assert_eq!(s.until, None);
        assert_eq!(plan_k(t(D + 1, 12, 0), &s), 3400);
        manual_night(t(D + 1, 12, 0), &v, &n, &mut s, false);
        assert_eq!(plan_k(t(D + 1, 22, 0), &s), 6500);
        // a temperature out of range is clamped
        let n2 = NightSettings { auto: false, k: 1000 };
        assert_eq!(night_plan(0, &v, &n2, &NightState { manual: Some(true), until: None }).k, 2700.0);
    }

    #[test]
    fn night_first_run_in_evening_skips() {
        let v = EveningSettings::default();
        // install on 8. 12. at 1:30 (evening of 7. 12.): off until morning, then automatic
        let s = initial_night(None, t(D + 1, 1, 30), &v);
        assert_eq!(s, NightState { manual: Some(false), until: Some(t(D + 1, 7, 0)) });
        assert_eq!(nk(t(D + 1, 1, 31), &s), (6500, false));
        assert_eq!(nk(t(D + 1, 20, 50), &s), (4000, false), "the next evening yes");
        // nothing during the day, the stored state stays
        assert_eq!(initial_night(None, t(D, 12, 0), &v), NightState::default());
        let saved = NightState { manual: Some(true), until: None };
        assert_eq!(initial_night(Some(saved), t(D, 22, 0), &v), saved);
        assert_eq!(night_boundary(t(D, 12, 0), &v), t(D, 20, 30));
        assert_eq!(night_boundary(t(D, 21, 0), &v), t(D + 1, 7, 0));
        assert_eq!(night_boundary(t(D + 1, 7, 0), &v), t(D + 1, 20, 30));
    }

    /// The evening fade length comes from the settings (`evening.fade_minutes`), not from a constant.
    #[test]
    fn fade_minutes_from_settings() {
        let s = EveningState::default();
        let n20 = EveningSettings::default();
        let n40 = EveningSettings { fade_min: 40, ..Default::default() };
        assert_eq!(n20.fade_s(), 20 * 60);
        assert_eq!(plan(t(D, 20, 40), &n20, &s), Step::Start { day: D, fraction: 0.5 });
        assert_eq!(plan(t(D, 20, 40), &n40, &s), Step::Start { day: D, fraction: 0.25 });
        assert_eq!(plan(t(D, 21, 10), &n40, &s), Step::Start { day: D, fraction: 1.0 });
    }
}
