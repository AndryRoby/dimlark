// Night light: warmer colours on demand and, optionally, automatically in the evening.
//
//
// A warm filter through the colour ramp of the graphics card (SetDeviceGammaRamp) for each monitor separately.
// The pure part (temperature to RGB multipliers and ramp, guess of the Windows limit, control through the Gamma trait) has tests;
// the Win32 part (WinGamma, Magnifier) is called only in normal mode. Test modes get NoGamma, which never changes
// the colours of monitors.
//
// The ramp is shared with colour calibration (an ICC profile with a VCGT tag, a calibrator, another colour tool).
// The app does not write any ramp until night light turns on. On the first warmer write it reads and remembers the
// ramp each monitor has (its "original"); when night light goes off, on exit, on sign-out and on a crash (panic hook
// and SetUnhandledExceptionFilter) it puts exactly that ramp back, not a linear one. A monitor whose ramp cannot be
// read gets no night light (the original could not be put back). The only write at start: a ramp that is exactly one
// of the app's own night ramps (left over when the process was killed) goes back to normal. `--reset-colors` sets
// a linear ramp on request.
use crate::ffi::{ws, DeleteDC, EnumDisplayMonitors, GetMonitorInfoW, BOOL, HDC, HMONITOR, LPARAM, MONITORINFOEXW, RECT};
use std::ffi::c_void;
use std::sync::{Mutex, TryLockError};

/// Warmest temperature of the slider.
pub const K_MIN: i32 = 2700;
/// Normal (night light off): the ramp is linear.
pub const K_NORMAL: i32 = 6500;
/// Default night light temperature.
pub const K_DEFAULT: i32 = 4000;
/// Step of the slider and of the limit search.
pub const K_STEP: i32 = 100;

/// Temperature clamped to 2700 to 6500 K.
pub fn clamp_k(k: i32) -> i32 {
    k.clamp(K_MIN, K_NORMAL)
}

/// One lobe of the CIE colour matching function fit: a Gaussian with a different width left and right of the peak.
fn lobe(nm: f64, peak: f64, left: f64, right: f64) -> f64 {
    let s = if nm < peak { left } else { right };
    (-0.5 * ((nm - peak) / s).powi(2)).exp()
}

/// Linear sRGB of a blackbody at `k` kelvin, computed here from first principles:
/// Planck's law, the CIE 1931 colour matching functions in the analytic fit of Wyman, Sloan and Shirley
/// (Journal of Computer Graphics Techniques, 2013) and the standard XYZ to linear sRGB matrix.
fn blackbody_rgb(k: f64) -> [f64; 3] {
    const C2: f64 = 1.4388e-2; // second radiation constant, m K
    let (mut x, mut y, mut z) = (0.0, 0.0, 0.0);
    for nm in 380..=780 {
        let nm = nm as f64;
        let m = nm * 1e-9;
        let p = 1.0 / (m.powi(5) * ((C2 / (m * k)).exp() - 1.0));
        x += p * (1.056 * lobe(nm, 599.8, 37.9, 31.0) + 0.362 * lobe(nm, 442.0, 16.0, 26.7) - 0.065 * lobe(nm, 501.1, 20.4, 26.2));
        y += p * (0.821 * lobe(nm, 568.8, 46.9, 40.5) + 0.286 * lobe(nm, 530.9, 16.3, 31.1));
        z += p * (1.217 * lobe(nm, 437.0, 11.8, 36.0) + 0.681 * lobe(nm, 459.0, 26.0, 13.8));
    }
    [3.2406 * x - 1.5372 * y - 0.4986 * z, -0.9689 * x + 1.8758 * y + 0.0415 * z, 0.0557 * x - 0.2040 * y + 1.0570 * z]
}

/// sRGB transfer curve: linear light to the value a colour ramp holds.
fn srgb_encode(v: f64) -> f64 {
    if v <= 0.003_130_8 {
        12.92 * v
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

/// Red, green and blue multipliers for a temperature in K: the blackbody colour relative to 6500 K (white),
/// scaled so the strongest channel is 1, sRGB encoded. Red is 1 in this range; at 6500 K exactly 1, 1, 1.
pub fn multipliers(k: i32) -> [f64; 3] {
    let k = clamp_k(k);
    if k >= K_NORMAL {
        return [1.0, 1.0, 1.0];
    }
    let c = blackbody_rgb(k as f64);
    let w = blackbody_rgb(K_NORMAL as f64);
    let rel = [c[0] / w[0], c[1] / w[1], c[2] / w[2]];
    let top = rel.iter().cloned().fold(f64::MIN, f64::max);
    [1.0, srgb_encode(rel[1] / top).min(1.0), srgb_encode(rel[2] / top).min(1.0)]
}

/// Colour ramp: 3 x 256 WORD (red, green, blue) in the order SetDeviceGammaRamp wants.
pub type Ramp = [[u16; 256]; 3];

/// Ramp for a temperature: value i x 257 x multiplier, rounded; linear at 6500 K.
pub fn ramp(k: i32) -> Ramp {
    let n = multipliers(k);
    let mut out = [[0u16; 256]; 3];
    for (c, channel) in out.iter_mut().enumerate() {
        for (i, v) in channel.iter_mut().enumerate() {
            *v = ((i as f64 * 257.0 * n[c]).round()).clamp(0.0, 65_535.0) as u16;
        }
    }
    out
}

/// Linear ramp (normal).
pub fn linear_ramp() -> Ramp {
    ramp(K_NORMAL)
}

/// Largest deviation from the linear ramp (0 to 65 535).
pub fn max_deviation(k: &Ramp) -> u32 {
    k.iter().flat_map(|channel| channel.iter().enumerate().map(|(i, &v)| (v as i32 - i as i32 * 257).unsigned_abs())).max().unwrap_or(0)
}

/// The ramp is linear (normal), with a tolerance of 512 (the driver may round the values to fewer bits).
pub fn is_linear(k: &Ramp) -> bool {
    max_deviation(k) <= 512
}

/// The read ramp matches the written one (tolerance 256, the driver may round the values).
pub fn same(a: &Ramp, b: &Ramp) -> bool {
    a.iter().zip(b).all(|(x, y)| x.iter().zip(y).all(|(&p, &q)| (p as i32 - q as i32).abs() <= 256))
}

/// The ramp is one of the app's own night ramps (temperatures in 10 K steps, as the app writes them): Some(temperature).
/// A linear ramp is not a night ramp. A calibration curve practically never matches (all 768 values within 256).
pub fn own_ramp(k: &Ramp) -> Option<i32> {
    if is_linear(k) {
        return None;
    }
    // cheap filter on the end of the blue channel first, the full comparison only near it; neighbours 10 K apart
    // may both be within the tolerance, so the closest one wins
    let diff = |a: &Ramp, b: &Ramp| a.iter().flatten().zip(b.iter().flatten()).map(|(&p, &q)| (p as i32 - q as i32).unsigned_abs()).sum::<u32>();
    (K_MIN..K_NORMAL)
        .step_by(10)
        .filter(|&t| {
            let b = (255.0 * 257.0 * multipliers(t)[2]).round() as i32;
            (b - k[2][255] as i32).abs() <= 256
        })
        .map(|t| (t, ramp(t)))
        .filter(|(_, r)| same(k, r))
        .min_by_key(|(_, r)| diff(k, r))
        .map(|(t, _)| t)
}

/// The ramp does not decrease in any channel.
pub fn is_monotonic(k: &Ramp) -> bool {
    k.iter().all(|channel| channel.windows(2).all(|w| w[0] <= w[1]))
}

/// A GUESS of the Windows rule without the GdiICMGammaRange key (the rule is not documented): no level may move
/// from neutral by more than half the range (32 768). By that 3300 K passes and 3200 K does not
/// (blue at 3300 K is 0.501, deviation 32 672). f.lux mentions a limit around 3400 K. The app finds the truth at run time:
/// SetDeviceGammaRamp returns FALSE or silently does not set the ramp, so it is always read back.
pub const DEVIATION_LIMIT_GUESS: u32 = 32_768;

pub fn windows_accepts_guess(k: &Ramp) -> bool {
    is_monotonic(k) && max_deviation(k) <= DEVIATION_LIMIT_GUESS
}

/// Warmest temperature (in 100 K steps) that Windows would accept by the guess.
pub fn warmest_guess() -> i32 {
    (K_MIN..=K_NORMAL).step_by(K_STEP as usize).find(|&k| windows_accepts_guess(&ramp(k))).unwrap_or(K_NORMAL)
}

/// Temperature rounded to 10 K (during a fade the ramp is written only on a change).
pub fn round_k(k: f32) -> i32 {
    ((k / 10.0).round() as i32 * 10).clamp(K_MIN, K_NORMAL)
}

// --- Control (pure part, tests through a fake Gamma) ---

/// Access to the colour ramp of monitors and to the Windows Magnifier. Real: WinGamma; test modes: NoGamma; tests: fake.
pub trait Gamma {
    /// SetDeviceGammaRamp on the monitor `device` (\\.\DISPLAY1); false = Windows returned FALSE or there is no DC.
    fn set(&mut self, device: &str, k: &Ramp) -> bool;
    /// GetDeviceGammaRamp (read only).
    fn read(&mut self, device: &str) -> Option<Ramp>;
    /// Colour filter of the Windows Magnifier for the whole screen: Some((target, base)) brings the temperature from `base` (what the
    /// ramp already does; 6500 = nothing) to `target`, None turns it off. Returns whether it worked.
    fn magnifier(&mut self, k: Option<(i32, i32)>) -> bool;
    /// The original ramp of a monitor while the app has changed it (Some), or put back (None); WinGamma keeps it for
    /// the restore on a crash. Test gammas ignore it.
    fn remember(&mut self, _device: &str, _original: Option<&Ramp>) {}
}

/// Result of writing a ramp to one monitor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Acceptance {
    /// Written and read back the same.
    Accepted,
    /// SetDeviceGammaRamp returned FALSE.
    Rejected,
    /// Returned TRUE, but the read ramp is different (Windows silently did not set it).
    Ignored,
    /// Returned TRUE, but the ramp cannot be read (counts as accepted).
    Unverified,
}

impl Acceptance {
    pub fn ok(self) -> bool {
        matches!(self, Acceptance::Accepted | Acceptance::Unverified)
    }
    pub fn text(self) -> &'static str {
        match self {
            Acceptance::Accepted => "accepted",
            Acceptance::Rejected => "refused (FALSE)",
            Acceptance::Ignored => "silently not set (read back differs)",
            Acceptance::Unverified => "written, cannot be read back",
        }
    }
}

/// Writes the ramp of a temperature and verifies it by reading.
pub fn write(g: &mut dyn Gamma, device: &str, k: i32) -> Acceptance {
    write_ramp(g, device, &ramp(k))
}

/// Writes any ramp (also a remembered original) and verifies it by reading.
pub fn write_ramp(g: &mut dyn Gamma, device: &str, rmp: &Ramp) -> Acceptance {
    if !g.set(device, rmp) {
        return Acceptance::Rejected;
    }
    match g.read(device) {
        Some(p) if same(&p, rmp) => Acceptance::Accepted,
        Some(_) => Acceptance::Ignored,
        None => Acceptance::Unverified,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct MonitorColor {
    /// \\.\DISPLAY1
    pub device: String,
    /// Name for the log (Left, Top, Main).
    pub name: String,
    /// Temperature the monitor really has (6500 = normal).
    pub k: i32,
    /// Warmest temperature Windows accepted on this monitor.
    pub accepted: Option<i32>,
    /// Coolest temperature Windows rejected (warmer ones are no longer tried).
    pub rejected: Option<i32>,
    /// Last write result (for the log on a change).
    pub last: Option<Acceptance>,
    /// The ramp the monitor had before the app changed it (calibration or linear); Some only while the app holds
    /// the ramp changed. Put back exactly when night light goes off and on exit.
    pub original: Option<Ramp>,
    /// Night light refused: the ramp cannot be read, so the original could not be put back.
    pub unreadable: bool,
}

impl MonitorColor {
    pub fn new(device: &str, name: &str) -> MonitorColor {
        MonitorColor {
            device: device.to_string(),
            name: name.to_string(),
            k: K_NORMAL,
            accepted: None,
            rejected: None,
            last: None,
            original: None,
            unreadable: false,
        }
    }
}

/// Before the first warmer write: reads and remembers the ramp the monitor has. A ramp that is one of the app's own
/// night ramps (left over after the process was killed, or kept by a monitor after a display change) counts as
/// normal (linear). false = the ramp cannot be read: night light is refused on this monitor.
fn capture(g: &mut dyn Gamma, m: &mut MonitorColor) -> bool {
    if m.original.is_some() {
        return true;
    }
    match g.read(&m.device) {
        Some(p) => {
            let p = if own_ramp(&p).is_some() { linear_ramp() } else { p };
            g.remember(&m.device, Some(&p));
            m.original = Some(p);
            m.unreadable = false;
            true
        }
        None => false,
    }
}

/// Puts the remembered original ramp back (nothing to do when the app has not changed the ramp). The original is
/// forgotten only after a successful write, so a failed one is tried again later (night light off again, exit).
fn put_back(g: &mut dyn Gamma, m: &mut MonitorColor) -> Option<Acceptance> {
    let o = m.original?;
    let r = write_ramp(g, &m.device, &o);
    if r.ok() {
        m.original = None;
        g.remember(&m.device, None);
    }
    Some(r)
}

/// Colour control of all monitors: requested temperature, search for the Windows limit, Magnifier as a fallback, restore.
pub struct ColorController {
    pub gamma: Box<dyn Gamma>,
    pub monitors: Vec<MonitorColor>,
    /// Last requested temperature (6500 = off).
    pub k: i32,
    /// The Windows Magnifier is on: Some(base) = the temperature all monitors have through the ramp (6500 = the ramp
    /// does not work at all); the Magnifier brings the rest to the requested temperature.
    pub magnifier: Option<i32>,
    /// The last Magnifier attempt failed (logged only once).
    pub magnifier_failed: bool,
    /// The app set a non-linear ramp or the Magnifier at some point: normal must be restored on exit.
    pub used: bool,
    /// Colours locked to normal (after `finish`: app exit, WM_ENDSESSION, sign-out): neither `set` nor `check`
    /// turn the ramp or the Magnifier on again (plan timer, slider, hotkey, wake-up, monitor change).
    pub locked: bool,
}

impl ColorController {
    pub fn new(gamma: Box<dyn Gamma>, monitors: &[(String, String)]) -> ColorController {
        ColorController {
            gamma,
            monitors: monitors.iter().map(|(z, m)| MonitorColor::new(z, m)).collect(),
            k: K_NORMAL,
            magnifier: None,
            magnifier_failed: false,
            used: false,
            locked: false,
        }
    }

    /// At start: reads the ramp of every monitor and leaves it as it is (a calibration stays). The only write: a ramp
    /// that is exactly one of the app's own night ramps (left over when the process was killed and could not put the
    /// colours back) goes back to normal. Returns lines for the log.
    pub fn start(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        for m in &mut self.monitors {
            let (name, dev) = (&m.name, short_name(&m.device));
            match self.gamma.read(&m.device) {
                Some(rmp) if is_linear(&rmp) => out.push(format!("colours {name} ({dev}): ramp at start linear (normal)")),
                Some(rmp) => match own_ramp(&rmp) {
                    Some(t) => {
                        let r = write(self.gamma.as_mut(), &m.device, K_NORMAL);
                        out.push(format!(
                            "colours {name} ({dev}): ramp at start is a night light ramp of this app ({t} K, left over), back to normal: {}",
                            r.text()
                        ));
                    }
                    None => out.push(format!(
                        "colours {name} ({dev}): ramp at start is not linear (calibration or another program, deviation {}), left as it is",
                        max_deviation(&rmp)
                    )),
                },
                None => out.push(format!("colours {name} ({dev}): the ramp cannot be read, night light will be refused on this monitor")),
            }
            m.k = K_NORMAL;
        }
        out
    }

    /// New list of monitors (monitor change, wake-up): the Windows limit is found again (\\.\DISPLAYn may
    /// be a different monitor after the change and a rejection during a mode change may not hold). `set` then sets the ramp.
    /// A monitor that stays keeps its remembered original ramp (it is still put back when night light goes off).
    pub fn set_monitors(&mut self, monitors: &[(String, String)]) {
        let old = std::mem::take(&mut self.monitors);
        for o in old.iter().filter(|o| o.original.is_some() && !monitors.iter().any(|(z, _)| *z == o.device)) {
            self.gamma.remember(&o.device, None);
        }
        self.monitors = monitors
            .iter()
            .map(|(z, name)| {
                let mut m = MonitorColor::new(z, name);
                m.original = old.iter().find(|o| o.device == *z).and_then(|o| o.original);
                m
            })
            .collect();
    }

    /// Names of monitors where night light is refused because the ramp cannot be read (for the panel).
    pub fn refused(&self) -> Vec<String> {
        if self.k >= K_NORMAL {
            return Vec::new();
        }
        self.monitors.iter().filter(|m| m.unreadable).map(|m| m.name.clone()).collect()
    }

    /// Sets temperature `k` on all monitors. A monitor that rejects the ramp gets the warmest one
    /// Windows accepts (searched from the guessed limit towards 6500 K in 100 K steps, the result is remembered). When Windows does not allow the whole
    /// temperature, all monitors get a common limit through the ramp and the Windows Magnifier adds the rest (one filter
    /// for the whole screen, so the same base everywhere); when the ramp does not work at all, the Magnifier does the whole temperature. Returns lines
    /// for the log (only when the result of some monitor or of the Magnifier changed, not on every drag step).
    pub fn set(&mut self, k: i32) -> Vec<String> {
        if self.locked {
            return Vec::new();
        }
        let k = clamp_k(k);
        self.k = k;
        let mut out = Vec::new();
        // known limit (rejected temperature in memory): all monitors straight to it, without jumping back and forth
        let known =
            self.monitors.iter().filter_map(|m| m.rejected.filter(|&o| o >= k).map(|o| m.accepted.unwrap_or(o + K_STEP).max(o + K_STEP).min(K_NORMAL))).max();
        let target = known.map_or(k, |z| z.max(k));
        for m in &mut self.monitors {
            // warmer: the original ramp is remembered first; when it cannot be read, no night light on this monitor
            if target < K_NORMAL && !capture(self.gamma.as_mut(), m) {
                if !m.unreadable {
                    m.unreadable = true;
                    out.push(format!(
                        "colours {} ({}): night light refused, the ramp cannot be read (the original could not be put back)",
                        m.name,
                        short_name(&m.device)
                    ));
                }
                continue;
            }
            if target >= K_NORMAL {
                m.unreadable = false;
            }
            let (actual, result) = set_monitor(self.gamma.as_mut(), m, target);
            if actual < K_NORMAL {
                self.used = true;
            }
            // log: a new rejection (the limit is remembered and not tried again), a failed write, or turning on
            // (the monitor was at normal); not every drag or fade step
            let before = m.k;
            m.k = actual;
            m.last = Some(result);
            if !result.ok() && actual != target {
                out.push(format!(
                    "colours {} ({}): {target} K refused by Windows ({}), set to the warmest accepted {actual} K",
                    m.name,
                    short_name(&m.device),
                    result.text()
                ));
            } else if !result.ok() || (before >= K_NORMAL && actual < K_NORMAL) {
                out.push(format!("colours {} ({}): {target} K {}", m.name, short_name(&m.device), result.text()));
            }
        }
        // Windows did not allow the whole temperature: a common limit through the ramp on all monitors, the rest via the Windows Magnifier
        // (monitors with night light refused are left out: their ramp stays untouched)
        let limit = self.monitors.iter().filter(|m| !m.unreadable).map(|m| m.k).max().filter(|&l| k < K_NORMAL && l > k);
        match limit {
            Some(l) => {
                for m in self.monitors.iter_mut().filter(|m| !m.unreadable && m.k < l) {
                    if l >= K_NORMAL {
                        // the ramp works on no monitor: the original ramps back, the Magnifier does the whole temperature
                        if put_back(self.gamma.as_mut(), m).is_none_or(|r| r.ok()) {
                            m.k = K_NORMAL;
                        }
                    } else if write(self.gamma.as_mut(), &m.device, l).ok() {
                        m.k = l;
                    }
                }
                let ok = self.gamma.magnifier(Some((k, l)));
                let new = ok.then_some(l);
                // a failure is logged once (not on every drag step)
                let failure_new = !ok && !self.magnifier_failed;
                self.magnifier_failed = !ok;
                if new != self.magnifier || failure_new {
                    out.push(if l >= K_NORMAL {
                        format!("colours: the ramp works on no monitor, Windows Magnifier {k} K: {}", if ok { "on" } else { "failed" })
                    } else {
                        format!("colours: ramp down to {l} K, the rest to {k} K through Windows Magnifier: {}", if ok { "on" } else { "failed" })
                    });
                }
                self.magnifier = new;
                self.used |= ok;
            }
            None => {
                self.magnifier_failed = false;
                if self.magnifier.is_some() {
                    self.gamma.magnifier(None);
                    self.magnifier = None;
                    out.push("colours: Windows Magnifier off".to_string());
                }
            }
        }
        out
    }

    /// Warmest temperature the monitors really have (ramp and Magnifier); for the panel text about the Windows limit.
    pub fn limited_to(&self) -> Option<i32> {
        if self.magnifier.is_some() || self.k >= K_NORMAL {
            return None;
        }
        self.monitors.iter().map(|m| m.k).filter(|&s| s > self.k).max()
    }

    /// Check (plan timer, wake-up, unlock, monitor change): when night light is on and the read
    /// ramp differs from the set one (Windows reset it), sets it again. Returns lines for the log.
    pub fn check(&mut self) -> Vec<String> {
        if self.k >= K_NORMAL || self.locked {
            return Vec::new();
        }
        let mut out = Vec::new();
        // only monitors that carry a night ramp (a monitor at normal has its original, which is not checked)
        for m in self.monitors.iter_mut().filter(|m| m.k < K_NORMAL && !m.unreadable) {
            let expected = ramp(m.k);
            let ok = self.gamma.read(&m.device).is_none_or(|p| same(&p, &expected));
            if !ok {
                let r = write(self.gamma.as_mut(), &m.device, m.k);
                out.push(format!("colours {} ({}): the ramp was reset, again {} K: {}", m.name, short_name(&m.device), m.k, r.text()));
            }
        }
        out
    }

    /// Back to normal on all monitors: the remembered original ramp (not a linear one) where the app changed it,
    /// nothing elsewhere; the Magnifier off. Returns lines for the log.
    pub fn restore(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        for m in &mut self.monitors {
            if let Some(r) = put_back(self.gamma.as_mut(), m) {
                out.push(format!("colours {} ({}): back to the original ramp {}", m.name, short_name(&m.device), r.text()));
            }
            m.k = K_NORMAL;
            m.last = None;
            m.unreadable = false;
        }
        if self.magnifier.is_some() {
            self.gamma.magnifier(None);
            self.magnifier = None;
            out.push("colours: Windows Magnifier off".to_string());
        }
        self.k = K_NORMAL;
        out
    }

    /// On app exit: the original ramps back, if the app ever changed colours (otherwise the ramp is not touched).
    /// Then the colours are locked to normal (`locked`), nothing turns them on again.
    pub fn finish(&mut self) -> Vec<String> {
        let was = self.locked;
        self.locked = true;
        if was || (!self.used && self.k >= K_NORMAL) {
            return Vec::new();
        }
        self.restore()
    }
}

/// One monitor: the requested temperature, or the nearest cooler one Windows accepts.
/// Normal = the remembered original ramp put back; without one the app has not changed the ramp and writes nothing.
fn set_monitor(g: &mut dyn Gamma, m: &mut MonitorColor, k: i32) -> (i32, Acceptance) {
    if k >= K_NORMAL {
        return (K_NORMAL, put_back(g, m).unwrap_or(Acceptance::Accepted));
    }
    let mut target = k;
    if let Some(o) = m.rejected {
        if target <= o {
            target = m.accepted.unwrap_or(o + K_STEP).max(o + K_STEP).min(K_NORMAL);
        }
    }
    let mut first = None;
    loop {
        let r = write(g, &m.device, target);
        first.get_or_insert(r);
        if r.ok() {
            m.accepted = Some(m.accepted.map_or(target, |p| p.min(target)));
            // the first result tells whether Windows accepted the requested temperature
            let v = if target == k { r } else { first.unwrap_or(r) };
            return (target, v);
        }
        m.rejected = Some(m.rejected.map_or(target, |o| o.max(target)));
        if target >= K_NORMAL {
            return (K_NORMAL, r);
        }
        // next attempt: the guessed Windows limit, then cooler in 100 K steps
        let guess = warmest_guess();
        target = if target < guess { guess } else { target + K_STEP }.min(K_NORMAL);
        if target >= K_NORMAL {
            // not even 6400 K passed: the original ramp back and stop
            put_back(g, m);
            return (K_NORMAL, first.unwrap_or(r));
        }
    }
}

fn short_name(z: &str) -> &str {
    z.trim_start_matches(r"\\.\")
}

/// Test modes (snapshot, no-DDC): change nothing, "accept" everything and remember it only in memory.
#[derive(Default)]
pub struct NoGamma {
    ramps: Vec<(String, Ramp)>,
}

impl Gamma for NoGamma {
    fn set(&mut self, device: &str, k: &Ramp) -> bool {
        match self.ramps.iter_mut().find(|(z, _)| z == device) {
            Some(p) => p.1 = *k,
            None => self.ramps.push((device.to_string(), *k)),
        }
        true
    }
    fn read(&mut self, device: &str) -> Option<Ramp> {
        Some(self.ramps.iter().find(|(z, _)| z == device).map(|p| p.1).unwrap_or_else(linear_ramp))
    }
    fn magnifier(&mut self, _k: Option<(i32, i32)>) -> bool {
        false
    }
}

// --- Win32: ramp through the monitor DC and the Windows Magnifier ---

#[link(name = "gdi32")]
extern "system" {
    fn CreateDCW(driver: *const u16, device: *const u16, output: *const u16, init: *const c_void) -> HDC;
    fn SetDeviceGammaRamp(dc: HDC, ramp: *const c_void) -> BOOL;
    fn GetDeviceGammaRamp(dc: HDC, ramp: *mut c_void) -> BOOL;
}

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryW(name: *const u16) -> isize;
    fn GetProcAddress(m: isize, name: *const u8) -> *const c_void;
    fn FreeLibrary(m: isize) -> BOOL;
    fn SetUnhandledExceptionFilter(f: Option<unsafe extern "system" fn(*const c_void) -> i32>) -> *const c_void;
}

/// Function from a library loaded only when needed (LoadLibraryW, the library stays loaded); null = not there.
pub fn function(dll: &str, name: &std::ffi::CStr) -> *const c_void {
    unsafe {
        let lib = LoadLibraryW(ws(dll).as_ptr());
        if lib == 0 {
            return std::ptr::null();
        }
        GetProcAddress(lib, name.as_ptr() as *const u8)
    }
}

/// Original ramps of monitors the app has changed (for the restore on a crash; filled only by WinGamma, never in test modes).
static ORIGINALS: Mutex<Vec<(String, Ramp)>> = Mutex::new(Vec::new());

/// The list of originals even after a panic in another thread (poisoned lock); None if it is held right now.
fn originals() -> Option<std::sync::MutexGuard<'static, Vec<(String, Ramp)>>> {
    match ORIGINALS.try_lock() {
        Ok(g) => Some(g),
        Err(TryLockError::Poisoned(p)) => Some(p.into_inner()),
        Err(TryLockError::WouldBlock) => None,
    }
}

/// Monitor DC (\\.\DISPLAY1), DeleteDC at the end.
struct Dc(HDC);
impl Dc {
    fn open(device: &str) -> Option<Dc> {
        let dc = unsafe { CreateDCW(ws("DISPLAY").as_ptr(), ws(device).as_ptr(), std::ptr::null(), std::ptr::null()) };
        (dc != 0).then_some(Dc(dc))
    }
}
impl Drop for Dc {
    fn drop(&mut self) {
        unsafe { DeleteDC(self.0) };
    }
}

/// Real colour ramp (normal mode) and the Magnifier as a fallback.
#[derive(Default)]
pub struct WinGamma {
    magnifier: Option<Magnifier>,
}

impl Gamma for WinGamma {
    fn set(&mut self, device: &str, k: &Ramp) -> bool {
        let Some(dc) = Dc::open(device) else { return false };
        unsafe { SetDeviceGammaRamp(dc.0, k.as_ptr() as *const c_void) != 0 }
    }
    fn read(&mut self, device: &str) -> Option<Ramp> {
        read_ramp(device)
    }
    fn remember(&mut self, device: &str, original: Option<&Ramp>) {
        // the lock is held only for this short update; the crash handler uses try_lock
        let mut v = ORIGINALS.lock().unwrap_or_else(|p| p.into_inner());
        v.retain(|(z, _)| z != device);
        if let Some(o) = original {
            v.push((device.to_string(), *o));
        }
    }
    fn magnifier(&mut self, k: Option<(i32, i32)>) -> bool {
        match k {
            Some((k, base)) => {
                if self.magnifier.is_none() {
                    self.magnifier = Magnifier::new();
                }
                // the Magnifier filter ends with the process, so a crash needs nothing here
                self.magnifier.as_ref().is_some_and(|l| l.set(k, base))
            }
            None => {
                self.magnifier = None; // Drop: filter back, MagUninitialize, FreeLibrary
                true
            }
        }
    }
}

/// GetDeviceGammaRamp (read only).
pub fn read_ramp(device: &str) -> Option<Ramp> {
    let dc = Dc::open(device)?;
    let mut k: Ramp = [[0; 256]; 3];
    (unsafe { GetDeviceGammaRamp(dc.0, k.as_mut_ptr() as *mut c_void) } != 0).then_some(k)
}

/// Colour matrix of the Magnifier (MAGCOLOREFFECT, 5 x 5 float, row vector x matrix).
#[repr(C)]
struct MagColorEffect {
    transform: [[f32; 5]; 5],
}

type MagFn = unsafe extern "system" fn() -> BOOL;
type MagSetFn = unsafe extern "system" fn(*const MagColorEffect) -> BOOL;

/// Windows Magnifier (Magnification.dll): a colour filter for the whole screen. The library loads only when needed
/// (LoadLibraryW); on Drop the filter is restored, MagUninitialize is called and the library is freed. The filter also ends with the process.
pub struct Magnifier {
    lib: isize,
    set_fn: MagSetFn,
    finish_fn: MagFn,
}

impl Magnifier {
    pub fn new() -> Option<Magnifier> {
        unsafe {
            let lib = LoadLibraryW(ws("Magnification.dll").as_ptr());
            if lib == 0 {
                return None;
            }
            let init = GetProcAddress(lib, c"MagInitialize".as_ptr() as *const u8);
            let set = GetProcAddress(lib, c"MagSetFullscreenColorEffect".as_ptr() as *const u8);
            let un = GetProcAddress(lib, c"MagUninitialize".as_ptr() as *const u8);
            if init.is_null() || set.is_null() || un.is_null() {
                FreeLibrary(lib);
                return None;
            }
            let init: MagFn = std::mem::transmute(init);
            if init() == 0 {
                FreeLibrary(lib);
                return None;
            }
            Some(Magnifier { lib, set_fn: std::mem::transmute::<*const c_void, MagSetFn>(set), finish_fn: std::mem::transmute::<*const c_void, MagFn>(un) })
        }
    }

    /// Filter that brings temperature `base` (already set by the ramp) to `k`.
    pub fn set(&self, k: i32, base: i32) -> bool {
        let e = matrix(k, base);
        unsafe { (self.set_fn)(&e) != 0 }
    }
}

impl Drop for Magnifier {
    fn drop(&mut self) {
        unsafe {
            let e = matrix(K_NORMAL, K_NORMAL);
            (self.set_fn)(&e);
            (self.finish_fn)();
            FreeLibrary(self.lib);
        }
    }
}

/// Diagonal matrix: multipliers of temperature `k` divided by multipliers of `base` (ramp x Magnifier = multipliers of `k`).
fn matrix(k: i32, base: i32) -> MagColorEffect {
    let n = multipliers(k);
    let z = multipliers(base);
    let mut t = [[0f32; 5]; 5];
    t[0][0] = (n[0] / z[0]) as f32;
    t[1][1] = (n[1] / z[1]) as f32;
    t[2][2] = (n[2] / z[2]) as f32;
    t[3][3] = 1.0;
    t[4][4] = 1.0;
    MagColorEffect { transform: t }
}

unsafe extern "system" fn zber(h: HMONITOR, _dc: HDC, _r: *mut RECT, lp: LPARAM) -> BOOL {
    (*(lp as *mut Vec<isize>)).push(h);
    1
}

/// Devices (\\.\DISPLAYn) of all monitors; no registry and no dxva2 (also for the restore on a crash).
pub fn devices() -> Vec<String> {
    let mut hm: Vec<isize> = Vec::new();
    unsafe { EnumDisplayMonitors(0, std::ptr::null(), Some(zber), &mut hm as *mut Vec<isize> as LPARAM) };
    hm.into_iter()
        .filter_map(|h| unsafe {
            let mut mi: MONITORINFOEXW = std::mem::zeroed();
            mi.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
            (GetMonitorInfoW(h, &mut mi) != 0).then(|| {
                let n = mi.szDevice.iter().position(|&c| c == 0).unwrap_or(mi.szDevice.len());
                String::from_utf16_lossy(&mi.szDevice[..n])
            })
        })
        .collect()
}

/// Restore on a crash: the remembered original ramp on every monitor the app changed (no log; nothing when the
/// app has not changed any ramp, so a calibration stays).
pub fn restore_after_crash() {
    let Some(v) = originals() else { return };
    for (z, o) in v.iter() {
        if let Some(dc) = Dc::open(z) {
            unsafe { SetDeviceGammaRamp(dc.0, o.as_ptr() as *const c_void) };
        }
    }
}

unsafe extern "system" fn on_exception(_info: *const c_void) -> i32 {
    restore_after_crash();
    0 // EXCEPTION_CONTINUE_SEARCH: Windows handles the crash further as before
}

/// Panic hook and SetUnhandledExceptionFilter: colours are restored even on a crash (normal mode).
pub fn install_crash_guard() {
    let old = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_after_crash();
        old(info);
    }));
    unsafe { SetUnhandledExceptionFilter(Some(on_exception)) };
}

/// --reset-colors: linear ramp on all monitors and verification by reading.
pub fn restore_everywhere() -> Vec<String> {
    let z = devices();
    if z.is_empty() {
        return vec!["no monitor".into()];
    }
    let mut g = WinGamma::default();
    z.iter().map(|z| format!("{}: back to normal {}", short_name(z), write(&mut g, z, K_NORMAL).text())).collect()
}

/// --list-colors: current ramp of every monitor (read only), whether it is linear, and the guessed limit.
pub fn print_colors() -> Vec<String> {
    let mut out: Vec<String> = devices()
        .iter()
        .map(|z| match read_ramp(z) {
            Some(k) => {
                let n = |c: usize| k[c][255];
                format!(
                    "{}: ramp {} (largest deviation {}, at the end R {} G {} B {})",
                    short_name(z),
                    if is_linear(&k) { "linear (normal)" } else { "NOT linear (calibration or another program)" },
                    max_deviation(&k),
                    n(0),
                    n(1),
                    n(2)
                )
            }
            None => format!("{}: the ramp cannot be read (GetDeviceGammaRamp failed)", short_name(z)),
        })
        .collect();
    out.push(format!("guess of the Windows limit without GdiICMGammaRange: warmest {} K (deviation at most {})", warmest_guess(), DEVIATION_LIMIT_GUESS));
    out
}

/// --probe-temperature 5000: temperature on all monitors, waits 1 s, restores normal and prints for each monitor
/// whether Windows accepted the ramp (written and read back). A short live probe.
pub fn probe_temperature(k: i32) -> Vec<String> {
    let k = clamp_k(k);
    let z = devices();
    // the same path as the app: ColorController (ramp, Windows limit, Magnifier for the rest)
    let mon: Vec<(String, String)> = z.iter().map(|z| (z.clone(), short_name(z).to_string())).collect();
    let mut r = ColorController::new(Box::new(WinGamma::default()), &mon);
    let mut out = r.set(k);
    // ramp end during the probe (at 5000 K blue should be 53388, normal 65535)
    for m in &r.monitors {
        let b = read_ramp(&m.device).map(|c| c[2][255].to_string()).unwrap_or_else(|| "?".into());
        out.push(format!("{}: ramp {} K, blue read at the end {b} (expected {})", m.name, m.k, ramp(m.k)[2][255]));
    }
    if let Some(l) = r.magnifier {
        out.push(format!("Windows Magnifier on: from {l} K to {k} K"));
    }
    std::thread::sleep(std::time::Duration::from_millis(1000));
    out.extend(r.restore());
    for m in &r.monitors {
        let after = read_ramp(&m.device).map(|c| if is_linear(&c) { "linear" } else { "NOT linear" }).unwrap_or("unreadable");
        out.push(format!("{}: ramp after the probe {after}", m.name));
    }
    out
}

/// --probe-magnifier 5000: colour filter of the Windows Magnifier for 1 s and back (fallback when the ramp does not work).
pub fn probe_magnifier(k: i32) -> Vec<String> {
    let k = clamp_k(k);
    let Some(l) = Magnifier::new() else {
        return vec!["Magnifier: Magnification.dll or MagInitialize failed".into()];
    };
    let ok = l.set(k, K_NORMAL);
    std::thread::sleep(std::time::Duration::from_millis(1000));
    drop(l); // filter back, MagUninitialize, FreeLibrary
    vec![format!("Magnifier: MagSetFullscreenColorEffect {k} K {}; back to normal after 1 s", if ok { "TRUE" } else { "FALSE" })]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[test]
    fn multipliers_and_ramp() {
        assert_eq!(multipliers(6500), [1.0, 1.0, 1.0]);
        assert_eq!(ramp(6500), linear_ramp());
        assert!(is_linear(&ramp(6500)));
        assert_eq!(max_deviation(&linear_ramp()), 0);
        for (i, v) in linear_ramp()[2].iter().enumerate() {
            assert_eq!(*v as usize, i * 257, "6500 K = linear");
        }
        // values at the end of the ramp (255 x 257 x multiplier)
        // (Planck, CIE 1931 fit, sRGB; at 4000 K green 0.853 and blue 0.651 of full)
        let k5 = ramp(5000);
        assert_eq!((k5[0][255], k5[1][255], k5[2][255]), (65_535, 60_764, 53_599));
        let near = |v: u16, want: i32| (v as i32 - want).abs() <= 8;
        let k4 = ramp(4000);
        assert_eq!(k4[0][255], 65_535);
        assert!(near(k4[1][255], 55_914) && near(k4[2][255], 42_683), "{} {}", k4[1][255], k4[2][255]);
        let k27 = ramp(2700);
        assert_eq!(k27[0][255], 65_535);
        assert!(near(k27[1][255], 45_882) && near(k27[2][255], 22_931), "{} {}", k27[1][255], k27[2][255]);
        // computed for every kelvin, between its neighbours; range clamping
        let n = multipliers(4050);
        assert!(n[1] > multipliers(4000)[1] && n[1] < multipliers(4100)[1]);
        assert!(n[2] > multipliers(4000)[2] && n[2] < multipliers(4100)[2]);
        assert_eq!(multipliers(1000), multipliers(2700));
        assert_eq!(multipliers(9000), multipliers(6500));
        assert_eq!(clamp_k(2000), K_MIN);
    }

    #[test]
    fn ramp_monotonic_and_warmer() {
        let mut previous = linear_ramp();
        for k in (K_MIN..=K_NORMAL).rev().step_by(50) {
            let rmp = ramp(k);
            assert!(is_monotonic(&rmp), "{k} K monotonic");
            assert_eq!(rmp[0][0], 0);
            // warmer = less blue and green, red stays
            assert!(rmp[2][255] <= previous[2][255] && rmp[1][255] <= previous[1][255], "{k} K");
            assert_eq!(rmp[0], linear_ramp()[0]);
            previous = rmp;
        }
        let mut bad = linear_ramp();
        bad[1][10] = 0;
        assert!(!is_monotonic(&bad));
    }

    #[test]
    fn windows_limit_guess() {
        assert!(windows_accepts_guess(&ramp(6500)));
        assert!(windows_accepts_guess(&ramp(4000)));
        assert!(windows_accepts_guess(&ramp(3300)), "blue 0.501: deviation 32 672");
        assert!(!windows_accepts_guess(&ramp(3200)));
        assert!(!windows_accepts_guess(&ramp(2700)));
        assert_eq!(warmest_guess(), 3300);
        assert_eq!(round_k(4004.0), 4000);
        assert_eq!(round_k(5255.0), 5260);
        assert_eq!(round_k(9000.0), 6500);
    }

    /// Fake ramp: records calls; Windows accepts only ramps with a temperature of at least `limit` on a device
    /// (FALSE or silently), or "resets" it after a while.
    #[derive(Default)]
    struct GammaCall {
        calls: Vec<String>,
        ramps: Vec<(String, Ramp)>,
        magnifier: Option<(i32, i32)>,
        /// every SetDeviceGammaRamp returns FALSE (a failed write)
        fail: bool,
        /// devices whose ramp cannot be read (GetDeviceGammaRamp fails)
        unreadable: Vec<String>,
    }

    struct FakeGamma {
        z: Rc<RefCell<GammaCall>>,
        limit: Vec<(String, i32)>,
        silent: bool,
        magnifier_on: bool,
    }

    impl FakeGamma {
        fn new(limit: &[(&str, i32)], silent: bool) -> (FakeGamma, Rc<RefCell<GammaCall>>) {
            let z = Rc::new(RefCell::new(GammaCall::default()));
            (FakeGamma { z: z.clone(), limit: limit.iter().map(|(a, b)| (a.to_string(), *b)).collect(), silent, magnifier_on: true }, z)
        }
    }

    fn ramp_temperature(k: &Ramp) -> i32 {
        (K_MIN..=K_NORMAL).find(|&t| ramp(t) == *k).unwrap_or(-1)
    }

    impl Gamma for FakeGamma {
        fn set(&mut self, dev: &str, k: &Ramp) -> bool {
            let t = ramp_temperature(k);
            let h = self.limit.iter().find(|p| p.0 == dev).map(|p| p.1).unwrap_or(K_MIN);
            let mut z = self.z.borrow_mut();
            z.calls.push(format!("set {dev} {t}"));
            if z.fail {
                return false;
            }
            // (t = -1: not a temperature ramp, e.g. a calibration put back; Windows accepts it)
            if t >= 0 && t < h {
                return self.silent; // FALSE, or TRUE without setting it
            }
            match z.ramps.iter_mut().find(|p| p.0 == dev) {
                Some(p) => p.1 = *k,
                None => z.ramps.push((dev.to_string(), *k)),
            }
            true
        }
        fn read(&mut self, dev: &str) -> Option<Ramp> {
            let mut z = self.z.borrow_mut();
            z.calls.push(format!("read {dev}"));
            if z.unreadable.iter().any(|u| u == dev) {
                return None;
            }
            Some(z.ramps.iter().find(|p| p.0 == dev).map(|p| p.1).unwrap_or_else(linear_ramp))
        }
        fn magnifier(&mut self, k: Option<(i32, i32)>) -> bool {
            let mut z = self.z.borrow_mut();
            z.calls.push(format!("magnifier {k:?}"));
            z.magnifier = if self.magnifier_on { k } else { None };
            self.magnifier_on || k.is_none()
        }
    }

    fn mon() -> Vec<(String, String)> {
        vec![("A".into(), "Left".into()), ("B".into(), "Top".into()), ("C".into(), "Main".into())]
    }

    fn ramp_to(z: &Rc<RefCell<GammaCall>>, dev: &str) -> i32 {
        z.borrow().ramps.iter().find(|p| p.0 == dev).map(|p| ramp_temperature(&p.1)).unwrap_or(K_NORMAL)
    }

    #[test]
    fn set_and_restore_all_accept() {
        let (g, z) = FakeGamma::new(&[], false);
        let mut r = ColorController::new(Box::new(g), &mon());
        let log = r.set(4000);
        assert_eq!(log.len(), 3, "{log:?}");
        assert!(log[0].contains("4000 K accepted"), "{log:?}");
        assert!(["A", "B", "C"].iter().all(|m| ramp_to(&z, m) == 4000));
        assert_eq!(r.limited_to(), None);
        // a next step with the same result is not written to the log
        assert!(r.set(4100).is_empty());
        let log = r.finish();
        assert_eq!(log.len(), 3);
        assert!(["A", "B", "C"].iter().all(|m| ramp_to(&z, m) == K_NORMAL), "normal at the end");
        assert_eq!(r.k, K_NORMAL);
    }

    #[test]
    fn after_finish_colors_locked_to_normal() {
        // WM_ENDSESSION or sign-out: after that the plan timer, the slider and the check turn nothing on
        let (g, z) = FakeGamma::new(&[("C", 3400)], false);
        let mut r = ColorController::new(Box::new(g), &mon());
        r.set(3000);
        assert!(z.borrow().magnifier.is_some());
        r.finish();
        assert!(r.locked);
        assert!(r.set(4000).is_empty());
        assert!(r.set(3000).is_empty());
        assert!(["A", "B", "C"].iter().all(|m| ramp_to(&z, m) == K_NORMAL), "locked to normal");
        assert_eq!(z.borrow().magnifier, None, "the Magnifier stays off");
        assert_eq!(r.k, K_NORMAL);
        assert!(r.check().is_empty());
        assert!(r.finish().is_empty(), "a second end writes nothing");
    }

    #[test]
    fn rejected_ramp_limit_and_magnifier_for_rest() {
        // Main (C) accepts only from 3400 K and returns FALSE; the others everything
        let (g, z) = FakeGamma::new(&[("C", 3400)], false);
        let mut r = ColorController::new(Box::new(g), &mon());
        let log = r.set(2700);
        // all monitors through the ramp at the common limit 3400 K, the rest down to 2700 K via the Magnifier
        assert!(["A", "B", "C"].iter().all(|m| ramp_to(&z, m) == 3400), "from the guess 3300 in 100 K steps");
        assert!(log.iter().any(|l| l.contains("Main") && l.contains("warmest accepted 3400 K")), "{log:?}");
        assert!(log.iter().any(|l| l.contains("the rest to 2700 K through Windows Magnifier: on")), "{log:?}");
        assert_eq!(z.borrow().magnifier, Some((2700, 3400)));
        assert_eq!(r.magnifier, Some(3400));
        assert_eq!(r.limited_to(), None);
        // it remembers the limit: further dragging below it goes straight to 3400 K (no probing and no jumping back and forth)
        z.borrow_mut().calls.clear();
        assert!(r.set(3000).is_empty(), "the same result is not logged again");
        let v = z.borrow().calls.clone();
        assert!(v.contains(&"set C 3400".to_string()) && !v.iter().any(|x| x.ends_with(" 3000") || x.ends_with(" 3300")), "{v:?}");
        assert_eq!(z.borrow().magnifier, Some((3000, 3400)));
        // cooler than the limit: only the ramp, the Magnifier turns off
        let log = r.set(4000);
        assert!(["A", "B", "C"].iter().all(|m| ramp_to(&z, m) == 4000));
        assert_eq!((r.magnifier, z.borrow().magnifier), (None, None));
        assert!(log.iter().any(|l| l.contains("Windows Magnifier off")), "{log:?}");
        // the Magnifier fails: the common limit stays and the panel shows it
        let (mut g2, z2) = FakeGamma::new(&[("C", 3400)], false);
        g2.magnifier_on = false;
        let mut r2 = ColorController::new(Box::new(g2), &mon());
        let log = r2.set(2700);
        assert!(log.iter().any(|l| l.contains("through Windows Magnifier: failed")), "{log:?}");
        assert!(["A", "B", "C"].iter().all(|m| ramp_to(&z2, m) == 3400));
        assert_eq!(r2.limited_to(), Some(3400));
    }

    #[test]
    fn silent_unset_ramp_found_by_reading() {
        // Windows returns TRUE but does not set the ramp (documented behaviour): found only by reading
        let (mut g, z) = FakeGamma::new(&[("A", 3500), ("B", 3500), ("C", 3500)], true);
        g.magnifier_on = false;
        let mut r = ColorController::new(Box::new(g), &mon());
        r.set(3000);
        assert!(["A", "B", "C"].iter().all(|m| ramp_to(&z, m) == 3500));
        assert_eq!(r.limited_to(), Some(3500));
        assert_eq!(r.monitors[0].rejected, Some(3400));
    }

    #[test]
    fn ramp_nowhere_magnifier_fallback() {
        // the ramp works on no monitor, not even at 6400 K: the Magnifier does the whole temperature and turns off on off and exit
        let (g, z) = FakeGamma::new(&[("A", 9999), ("B", 9999), ("C", 9999)], false);
        let mut r = ColorController::new(Box::new(g), &mon());
        let log = r.set(4000);
        assert_eq!(r.magnifier, Some(K_NORMAL), "{log:?}");
        assert_eq!(z.borrow().magnifier, Some((4000, K_NORMAL)));
        assert!(log.iter().any(|l| l.contains("Windows Magnifier 4000 K: on")), "{log:?}");
        assert_eq!(r.limited_to(), None);
        r.set(K_NORMAL);
        assert_eq!(r.magnifier, None);
        assert_eq!(z.borrow().magnifier, None);
        r.set(3000);
        r.finish();
        assert_eq!(z.borrow().magnifier, None, "Magnifier off at the end");
        assert_eq!(r.magnifier, None);
    }

    /// A calibration curve (as from an ICC profile with VCGT): not linear, red not linear either.
    fn calibration() -> Ramp {
        let gain = [0.97, 1.0, 0.92];
        let mut k = [[0u16; 256]; 3];
        for (c, channel) in k.iter_mut().enumerate() {
            for (i, v) in channel.iter_mut().enumerate() {
                *v = (65_535.0 * (i as f64 / 255.0).powf(1.08) * gain[c]).round() as u16;
            }
        }
        k
    }

    fn ramp_of(z: &Rc<RefCell<GammaCall>>, dev: &str) -> Ramp {
        z.borrow().ramps.iter().find(|p| p.0 == dev).map(|p| p.1).unwrap_or_else(linear_ramp)
    }

    fn sets(z: &Rc<RefCell<GammaCall>>) -> Vec<String> {
        z.borrow().calls.iter().filter(|x| x.starts_with("set")).cloned().collect()
    }

    #[test]
    fn own_ramp_recognised_calibration_not() {
        assert_eq!(own_ramp(&ramp(4000)), Some(4000));
        assert_eq!(own_ramp(&ramp(3370)), Some(3370));
        assert_eq!(own_ramp(&linear_ramp()), None);
        let c = calibration();
        assert!(!is_linear(&c), "the test calibration must not count as linear");
        assert_eq!(own_ramp(&c), None);
    }

    #[test]
    fn start_without_night_light_writes_no_ramp() {
        // A calibrated, B linear, C cannot be read: start, the check, normal and exit write nothing
        let (g, z) = FakeGamma::new(&[], false);
        z.borrow_mut().ramps.push(("A".into(), calibration()));
        z.borrow_mut().unreadable.push("C".into());
        let mut r = ColorController::new(Box::new(g), &mon());
        let log = r.start();
        assert!(log[0].contains("not linear") && log[0].contains("left as it is"), "{log:?}");
        assert!(log[1].contains("linear (normal)"), "{log:?}");
        assert!(log[2].contains("cannot be read"), "{log:?}");
        assert!(r.check().is_empty());
        assert!(r.set(K_NORMAL).is_empty());
        assert!(r.finish().is_empty());
        assert!(sets(&z).is_empty(), "no SetDeviceGammaRamp without night light: {:?}", z.borrow().calls);
        assert_eq!(ramp_of(&z, "A"), calibration(), "the calibration stays");
    }

    #[test]
    fn start_resets_only_own_leftover_ramp() {
        // B has a night ramp of this app left over (process killed); A a calibration
        let (g, z) = FakeGamma::new(&[], false);
        z.borrow_mut().ramps.push(("A".into(), calibration()));
        z.borrow_mut().ramps.push(("B".into(), ramp(3500)));
        let mut r = ColorController::new(Box::new(g), &mon());
        let log = r.start();
        assert!(log[1].contains("this app (3500 K") && log[1].contains("accepted"), "{log:?}");
        assert_eq!(sets(&z), vec!["set B 6500".to_string()]);
        assert_eq!(ramp_of(&z, "A"), calibration());
        assert_eq!(ramp_to(&z, "B"), K_NORMAL);
    }

    #[test]
    fn on_and_off_put_back_the_original_ramp() {
        let (g, z) = FakeGamma::new(&[], false);
        z.borrow_mut().ramps.push(("A".into(), calibration()));
        let mut r = ColorController::new(Box::new(g), &mon());
        r.start();
        r.set(4000);
        assert_eq!(ramp_to(&z, "A"), 4000);
        assert_eq!(r.monitors[0].original, Some(calibration()));
        assert_eq!(r.monitors[1].original, Some(linear_ramp()));
        // fade steps do not read the original again (it stays the first one)
        r.set(3800);
        assert_eq!(r.monitors[0].original, Some(calibration()));
        // off: exactly the calibration back, not a linear ramp
        let log = r.set(K_NORMAL);
        assert!(log.is_empty(), "{log:?}");
        assert_eq!(ramp_of(&z, "A"), calibration());
        assert_eq!(ramp_to(&z, "B"), K_NORMAL);
        assert!(r.monitors.iter().all(|m| m.original.is_none()), "forgotten after it is back");
        // on again (the calibration may have changed meanwhile: read again), then exit
        z.borrow_mut().ramps.retain(|p| p.0 != "A");
        z.borrow_mut().ramps.push(("A".into(), {
            let mut c = calibration();
            c[2][128] += 300;
            c
        }));
        let new_cal = ramp_of(&z, "A");
        r.set(3500);
        let log = r.finish();
        assert_eq!(log.len(), 3, "{log:?}");
        assert!(log[0].contains("back to the original ramp accepted"), "{log:?}");
        assert_eq!(ramp_of(&z, "A"), new_cal);
        assert_eq!(ramp_to(&z, "C"), K_NORMAL);
    }

    #[test]
    fn failed_put_back_is_tried_again() {
        let (g, z) = FakeGamma::new(&[], false);
        z.borrow_mut().ramps.push(("A".into(), calibration()));
        let mut r = ColorController::new(Box::new(g), &mon());
        r.set(4000);
        // writing the original fails (FALSE): the original stays remembered
        z.borrow_mut().fail = true;
        let log = r.set(K_NORMAL);
        assert!(log.iter().any(|l| l.contains("refused (FALSE)")), "{log:?}");
        assert_eq!(r.monitors[0].original, Some(calibration()));
        assert_eq!(ramp_to(&z, "A"), 4000);
        // on exit it is tried again and succeeds
        z.borrow_mut().fail = false;
        r.finish();
        assert_eq!(ramp_of(&z, "A"), calibration());
        assert!(r.monitors.iter().all(|m| m.original.is_none()));
        // a failed night write (FALSE everywhere) leaves the monitor at normal and the calibration as it was
        let (g, z) = FakeGamma::new(&[], false);
        z.borrow_mut().ramps.push(("A".into(), calibration()));
        z.borrow_mut().fail = true;
        let mut r = ColorController::new(Box::new(g), &mon());
        r.set(4000);
        assert_eq!(ramp_of(&z, "A"), calibration());
        assert!(r.monitors.iter().all(|m| m.k == K_NORMAL));
    }

    #[test]
    fn unreadable_ramp_refuses_night_light() {
        let (g, z) = FakeGamma::new(&[], false);
        z.borrow_mut().unreadable.push("C".into());
        let mut r = ColorController::new(Box::new(g), &mon());
        let log = r.set(4000);
        assert!(log.iter().any(|l| l.contains("Main") && l.contains("night light refused")), "{log:?}");
        assert!(!sets(&z).iter().any(|s| s.starts_with("set C")), "C is never written");
        assert_eq!((ramp_to(&z, "A"), ramp_to(&z, "B")), (4000, 4000));
        assert_eq!(r.refused(), vec!["Main".to_string()]);
        assert_eq!(r.magnifier, None, "a refused monitor does not pull the others to normal");
        // logged only once, not on every drag step
        assert!(!r.set(3900).iter().any(|l| l.contains("refused")));
        r.set(K_NORMAL);
        assert!(r.refused().is_empty());
        assert!(!sets(&z).iter().any(|s| s.starts_with("set C")));
    }

    #[test]
    fn finish_without_use_changes_nothing() {
        let (g, z) = FakeGamma::new(&[], false);
        let mut r = ColorController::new(Box::new(g), &mon());
        assert!(r.finish().is_empty());
        assert!(z.borrow().calls.is_empty(), "night light was not on: the ramp (a calibration, say) stays");
        // after finish the colours are locked: second part with a new controller
        let (g, z) = FakeGamma::new(&[], false);
        let mut r = ColorController::new(Box::new(g), &mon());
        r.set(5000);
        r.set(K_NORMAL);
        z.borrow_mut().calls.clear();
        assert!(r.finish().is_empty(), "the originals are already back");
        assert!(sets(&z).is_empty());
    }

    #[test]
    fn check_after_reset_sets_again() {
        let (g, z) = FakeGamma::new(&[], false);
        let mut r = ColorController::new(Box::new(g), &mon());
        assert!(r.check().is_empty(), "off: reads nothing");
        assert!(z.borrow().calls.is_empty());
        r.set(4000);
        assert!(r.check().is_empty(), "the ramp matches");
        // after wake-up or a monitor change Windows reset the ramp to linear
        z.borrow_mut().ramps.retain(|p| p.0 != "C");
        let log = r.check();
        assert_eq!(log.len(), 1, "{log:?}");
        assert!(log[0].contains("Main") && log[0].contains("again 4000 K"));
        assert_eq!(ramp_to(&z, "C"), 4000);
    }

    #[test]
    fn monitor_change_limit_again() {
        let (g, z) = FakeGamma::new(&[("C", 3400)], false);
        let mut r = ColorController::new(Box::new(g), &mon());
        r.set(3000);
        assert_eq!(r.monitors[2].rejected, Some(3300));
        r.set_monitors(&[("C".into(), "Main".into()), ("D".into(), "New".into())]);
        assert_eq!(r.monitors.len(), 2);
        // the limit is searched again, the remembered original stays (C), a new monitor has none yet (D)
        assert_eq!(MonitorColor { original: None, ..r.monitors[0].clone() }, MonitorColor::new("C", "Main"));
        assert_eq!(r.monitors[0].original, Some(linear_ramp()));
        assert_eq!(r.monitors[1].original, None);
        // after the change it is set again (the requested temperature stayed)
        r.set(r.k);
        assert_eq!((ramp_to(&z, "C"), ramp_to(&z, "D")), (3400, 3400), "common limit, the rest via the Magnifier");
        assert_eq!(r.magnifier, Some(3400));
    }

    #[test]
    fn no_gamma_in_test_mode() {
        let mut g = NoGamma::default();
        assert_eq!(write(&mut g, "A", 4000), Acceptance::Accepted);
        assert!(!g.magnifier(Some((4000, K_NORMAL))));
        g.remember("A", Some(&ramp(4000)));
        assert!(originals().is_none_or(|v| v.is_empty()), "a test gamma does not fill the crash list");
    }

    #[test]
    fn magnifier_matrix() {
        let m = matrix(4000, K_NORMAL);
        assert_eq!(m.transform[0][0], 1.0);
        assert!((m.transform[2][2] as f64 - multipliers(4000)[2]).abs() < 1e-6);
        assert_eq!(m.transform[4][4], 1.0);
        // the rest below the limit: ramp 3300 K x Magnifier = 2700 K
        let z = matrix(2700, 3300);
        let (k27, k33) = (multipliers(2700), multipliers(3300));
        assert!((z.transform[2][2] as f64 * k33[2] - k27[2]).abs() < 1e-6);
        assert!((z.transform[1][1] as f64 * k33[1] - k27[1]).abs() < 1e-6);
        assert_eq!(matrix(K_NORMAL, K_NORMAL).transform[2][2], 1.0);
        assert_eq!(std::mem::size_of::<MagColorEffect>(), 100);
    }
}
