// Settings (config.json in the data folder or the --config path) and the evening state (state.json next to it): own
// small JSON; a corrupt file = default values and the old one is renamed to *.corrupt.json. Hotkeys as text "Ctrl+Alt+PgUp".
use crate::json::{self, J};
use crate::logic::{time_text, EveningSettings, EveningState, NightSettings, NightState, MAX, MIN};
use std::path::{Path, PathBuf};

pub const MOD_ALT: u32 = 0x1;
pub const MOD_CONTROL: u32 = 0x2;
pub const MOD_SHIFT: u32 = 0x4;
pub const MOD_WIN: u32 = 0x8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hotkey {
    pub mods: u32,
    pub vk: u32,
}

/// Key name on a keycap (as in the settings picture).
pub fn key_name(vk: u32) -> Option<String> {
    let m = match vk {
        0x21 => "PgUp",
        0x22 => "PgDn",
        0x23 => "End",
        0x24 => "Home",
        0x25 => "Left",
        0x26 => "Up",
        0x27 => "Right",
        0x28 => "Down",
        0x2D => "Ins",
        0x2E => "Del",
        0x20 => "Space",
        0x08 => "Back",
        0x09 => "Tab",
        0x0D => "Enter",
        0x13 => "Pause",
        0x2C => "PrtSc",
        0x30..=0x39 | 0x41..=0x5A => return Some(char::from_u32(vk).unwrap().to_string()),
        0x60..=0x69 => return Some(format!("Num{}", vk - 0x60)),
        0x6A => "Num*",
        0x6B => "Num+",
        0x6D => "Num-",
        0x6F => "Num/",
        0x70..=0x87 => return Some(format!("F{}", vk - 0x6F)),
        0xBA => "OEM1",
        0xBB => "=",
        0xBC => ",",
        0xBD => "-",
        0xBE => ".",
        0xBF => "OEM2",
        0xC0 => "OEM3",
        0xDB => "OEM4",
        0xDC => "OEM5",
        0xDD => "OEM6",
        0xDE => "OEM7",
        0xAD => "Mute",
        0xAE => "VolDn",
        0xAF => "VolUp",
        _ => return None,
    };
    Some(m.to_string())
}

/// A modifier key (Ctrl, Alt, Shift, Win) alone cannot be a hotkey.
pub fn is_modifier(vk: u32) -> bool {
    matches!(vk, 0x10 | 0x11 | 0x12 | 0x5B | 0x5C | 0xA0..=0xA5)
}

impl Hotkey {
    pub const fn new(mods: u32, vk: u32) -> Hotkey {
        Hotkey { mods, vk }
    }
    /// A turned off hotkey (`""` in the config file): not registered.
    pub const NONE: Hotkey = Hotkey { mods: 0, vk: 0 };
    pub fn is_none(&self) -> bool {
        self.vk == 0
    }
    /// Parts for keycaps: ["Ctrl", "Alt", "PgUp"]; empty for a turned off hotkey.
    pub fn parts(&self) -> Vec<String> {
        let mut v = Vec::new();
        if self.is_none() {
            return v;
        }
        for (m, t) in [(MOD_CONTROL, "Ctrl"), (MOD_ALT, "Alt"), (MOD_SHIFT, "Shift"), (MOD_WIN, "Win")] {
            if self.mods & m != 0 {
                v.push(t.to_string());
            }
        }
        v.push(key_name(self.vk).unwrap_or_else(|| format!("0x{:02X}", self.vk)));
        v
    }
    pub fn text(&self) -> String {
        self.parts().join("+")
    }
    pub fn parse(t: &str) -> Option<Hotkey> {
        let parts: Vec<&str> = t.split('+').map(str::trim).collect();
        let (key, modes) = parts.split_last()?;
        let mut mods = 0;
        for m in modes {
            mods |= match m.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => MOD_CONTROL,
                "alt" => MOD_ALT,
                "shift" => MOD_SHIFT,
                "win" => MOD_WIN,
                _ => return None,
            };
        }
        let vk = if let Some(h) = key.strip_prefix("0x") {
            u32::from_str_radix(h, 16).ok()?
        } else {
            (1..=0xFEu32).find(|&v| key_name(v).is_some_and(|m| m.eq_ignore_ascii_case(key)))?
        };
        (mods != 0 && !is_modifier(vk)).then_some(Hotkey { mods, vk })
    }
}

/// Order of hotkeys in the settings and their JSON keys (object `hotkeys` in config.json).
pub const HOTKEY_KEYS: [&str; 6] = ["all_brighter", "all_darker", "one_brighter", "one_darker", "evening", "night_light"];
pub const HK_ALL_UP: usize = 0;
pub const HK_ALL_DOWN: usize = 1;
pub const HK_ONE_UP: usize = 2;
pub const HK_ONE_DOWN: usize = 3;
pub const HK_EVENING: usize = 4;
pub const HK_NIGHT: usize = 5;
pub const HOTKEY_COUNT: usize = 6;

/// Ctrl+Alt+End (night light) does not collide with common tools: Flow Launcher Alt+Space, espanso ";;", input
/// language Alt+Shift, PowerToys Win+Shift+C/F/H/T and Win+Ctrl+Shift+M, the brightness hotkeys of this app.
pub const DEFAULT_HOTKEYS: [Hotkey; HOTKEY_COUNT] = [
    Hotkey::new(MOD_CONTROL | MOD_ALT, 0x21),
    Hotkey::new(MOD_CONTROL | MOD_ALT, 0x22),
    Hotkey::new(MOD_CONTROL | MOD_ALT | MOD_SHIFT, 0x21),
    Hotkey::new(MOD_CONTROL | MOD_ALT | MOD_SHIFT, 0x22),
    Hotkey::new(MOD_CONTROL | MOD_ALT, 0x24),
    Hotkey::new(MOD_CONTROL | MOD_ALT, 0x23),
];

/// Choices of wheel step and times in the settings.
pub const WHEEL_STEPS: [i32; 5] = [1, 2, 5, 10, 20];
/// Allowed values of `language`.
pub const LANGUAGES: [&str; 3] = ["auto", "en", "sk"];
/// Allowed ranges (minutes since midnight): evening start 18:00 to 23:30, morning 5:00 to 10:00.
pub const EVENING_START_RANGE: (i32, i32) = (18 * 60, 23 * 60 + 30);
pub const MORNING_RANGE: (i32, i32) = (5 * 60, 10 * 60);
pub const FADE_RANGE: (i32, i32) = (5, 60);
pub const TEMPERATURE_RANGE: (i32, i32) = (2700, 6500);
/// Name of the data folder under %APPDATA% and of the config file in it.
pub const APP_DIR: &str = "dimlark";
pub const CONFIG_FILE: &str = "config.json";
pub const STATE_FILE: &str = "state.json";

/// Morning brightness of one monitor, identified by the EDID model and the position in the layout.
#[derive(Clone, Debug, PartialEq)]
pub struct MorningLevel {
    pub model: Option<String>,
    /// `main`, `left`, `right`, `top`, `bottom`, with a number for duplicates (`left 2`); always English.
    pub position: Option<String>,
    pub percent: i32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub language: String,
    pub hotkeys: [Hotkey; HOTKEY_COUNT],
    pub step: i32,
    pub evening: EveningSettings,
    /// Morning brightness per monitor; empty = the brightness from before the evening comes back.
    pub morning_levels: Vec<MorningLevel>,
    /// Items of `morning.levels` that could not be read (no percent, out of range, neither model nor position): kept
    /// as they are and written back after the known ones, so that saving from the window never drops them.
    pub kept_levels: Vec<J>,
    pub night: NightSettings,
    pub start_with_windows: bool,
}

impl Default for Config {
    /// Defaults for anyone: evening dimming, morning return and automatic night light are off until the user turns them on,
    /// start with Windows is off.
    fn default() -> Self {
        Config {
            language: "auto".into(),
            hotkeys: DEFAULT_HOTKEYS,
            step: 5,
            evening: EveningSettings { enabled: false, ..EveningSettings::default() },
            morning_levels: Vec::new(),
            kept_levels: Vec::new(),
            night: NightSettings { auto: false, ..NightSettings::default() },
            start_with_windows: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Loaded {
    /// No file: first run.
    New,
    Ok,
    /// The file could not be read as JSON: default values, the old one renamed.
    Corrupt,
    /// The file exists but reading failed (sharing, antivirus): default values only in memory, do not overwrite the file.
    Error,
}

/// Time "H:MM" to minutes since midnight.
pub fn parse_time(t: &str) -> Option<i32> {
    let (h, m) = t.trim().split_once(':')?;
    let (h, m): (i32, i32) = (h.parse().ok()?, m.parse().ok()?);
    ((0..24).contains(&h) && (0..60).contains(&m) && m.to_string().len() <= 2).then_some(h * 60 + m)
}

/// JSON string with escaping (quotes, backslashes, control characters).
pub fn json_text(s: &str) -> String {
    json::quote(s)
}

fn num(v: i64) -> J {
    J::Num(v as f64)
}

fn obj(v: Vec<(&str, J)>) -> J {
    J::Obj(v.into_iter().map(|(k, x)| (k.to_string(), x)).collect())
}

/// Whole number within a range (inclusive).
fn int_in(v: &J, (lo, hi): (i32, i32)) -> Option<i32> {
    let n = v.n()?;
    (n.fract() == 0.0 && n >= lo as f64 && n <= hi as f64).then_some(n as i32)
}

fn time_in(v: &J, (lo, hi): (i32, i32)) -> Option<i32> {
    v.s().and_then(parse_time).filter(|m| (lo..=hi).contains(m))
}

impl Config {
    /// The config as a JSON value, keys in the documented order.
    pub fn to_j(&self) -> J {
        let hk = J::Obj(HOTKEY_KEYS.iter().zip(&self.hotkeys).map(|(k, s)| (k.to_string(), J::Str(s.text()))).collect());
        let levels = J::Arr(
            self.morning_levels
                .iter()
                .map(|l| {
                    let mut v = Vec::new();
                    if let Some(m) = &l.model {
                        v.push(("model", J::Str(m.clone())));
                    }
                    if let Some(p) = &l.position {
                        v.push(("position", J::Str(p.clone())));
                    }
                    v.push(("percent", num(l.percent as i64)));
                    obj(v)
                })
                .chain(self.kept_levels.iter().cloned())
                .collect(),
        );
        obj(vec![
            ("version", num(1)),
            ("language", J::Str(self.language.clone())),
            ("start_with_windows", J::Bool(self.start_with_windows)),
            ("wheel_step", num(self.step as i64)),
            ("hotkeys", hk),
            (
                "evening",
                obj(vec![
                    ("enabled", J::Bool(self.evening.enabled)),
                    ("start", J::Str(time_text(self.evening.from_min))),
                    ("target", num(self.evening.target as i64)),
                    ("fade_minutes", num(self.evening.fade_min as i64)),
                ]),
            ),
            ("morning", obj(vec![("time", J::Str(time_text(self.evening.morning_min))), ("levels", levels)])),
            ("night_light", obj(vec![("auto", J::Bool(self.night.auto)), ("temperature", num(self.night.k as i64))])),
        ])
    }

    pub fn to_json(&self) -> String {
        json::write(&self.to_j())
    }

    /// From JSON; missing or bad items get their default value. None = not a JSON object.
    pub fn from_json(t: &str) -> Option<Config> {
        Config::from_json_report(t).map(|(c, _)| c)
    }

    /// Like `from_json`, plus the list of items whose value was bad and got the default (missing items are not errors).
    pub fn from_json_report(t: &str) -> Option<(Config, Vec<String>)> {
        let j = json::parse(t.trim_start_matches('\u{feff}'))?;
        if !matches!(j, J::Obj(_)) {
            return None;
        }
        let mut c = Config::default();
        let mut bad: Vec<String> = Vec::new();
        // a present item with a wrong value: noted, the default stays
        let mut check = |key: &str, v: &J, ok: bool| {
            if !ok && *v != J::Null {
                bad.push(key.to_string());
            }
        };
        let v = j.get("language");
        let lang = v.s().filter(|l| LANGUAGES.contains(l));
        check("language", v, lang.is_some());
        if let Some(l) = lang {
            c.language = l.to_string();
        }
        let v = j.get("start_with_windows");
        check("start_with_windows", v, matches!(v, J::Bool(_)));
        if let J::Bool(b) = v {
            c.start_with_windows = *b;
        }
        let v = j.get("wheel_step");
        let step = v.n().filter(|k| k.fract() == 0.0 && WHEEL_STEPS.contains(&(*k as i32)));
        check("wheel_step", v, step.is_some());
        if let Some(k) = step {
            c.step = k as i32;
        }
        let hk = j.get("hotkeys");
        check("hotkeys", hk, matches!(hk, J::Obj(_)));
        for (i, k) in HOTKEY_KEYS.iter().enumerate() {
            let v = hk.get(k);
            let parsed = match v.s() {
                Some(s) if s.trim().is_empty() => Some(Hotkey::NONE),
                Some(s) => Hotkey::parse(s),
                None => None,
            };
            check(&format!("hotkeys.{k}"), v, parsed.is_some());
            if let Some(s) = parsed {
                c.hotkeys[i] = s;
            }
        }
        let e = j.get("evening");
        check("evening", e, matches!(e, J::Obj(_)));
        let v = e.get("enabled");
        check("evening.enabled", v, matches!(v, J::Bool(_)));
        if let J::Bool(b) = v {
            c.evening.enabled = *b;
        }
        let v = e.get("start");
        let start = time_in(v, EVENING_START_RANGE);
        check("evening.start", v, start.is_some());
        if let Some(m) = start {
            c.evening.from_min = m;
        }
        let v = e.get("target");
        let target = int_in(v, (MIN, MAX));
        check("evening.target", v, target.is_some());
        if let Some(x) = target {
            c.evening.target = x;
        }
        let v = e.get("fade_minutes");
        let fade = int_in(v, FADE_RANGE);
        check("evening.fade_minutes", v, fade.is_some());
        if let Some(x) = fade {
            c.evening.fade_min = x;
        }
        let m = j.get("morning");
        check("morning", m, matches!(m, J::Obj(_)));
        let v = m.get("time");
        let time = time_in(v, MORNING_RANGE);
        check("morning.time", v, time.is_some());
        if let Some(x) = time {
            c.evening.morning_min = x;
        }
        let v = m.get("levels");
        check("morning.levels", v, matches!(v, J::Arr(_)));
        for (i, l) in v.arr().iter().enumerate() {
            let text = |k: &str| l.get(k).s().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
            let level = MorningLevel {
                model: text("model"),
                position: text("position").map(|p| p.to_lowercase()),
                percent: int_in(l.get("percent"), (MIN, MAX)).unwrap_or(-1),
            };
            if level.percent < 0 || (level.model.is_none() && level.position.is_none()) {
                bad.push(format!("morning.levels[{i}]"));
                c.kept_levels.push(l.clone());
            } else {
                c.morning_levels.push(level);
            }
        }
        let n = j.get("night_light");
        let mut check = |key: &str, v: &J, ok: bool| {
            if !ok && *v != J::Null {
                bad.push(key.to_string());
            }
        };
        check("night_light", n, matches!(n, J::Obj(_)));
        let v = n.get("auto");
        check("night_light.auto", v, matches!(v, J::Bool(_)));
        if let J::Bool(b) = v {
            c.night.auto = *b;
        }
        let v = n.get("temperature");
        let k = int_in(v, TEMPERATURE_RANGE);
        check("night_light.temperature", v, k.is_some());
        if let Some(k) = k {
            // step 100 K; 6500 K (normal) is clamped to 6400 K, otherwise the switch would not react
            c.night.k = crate::logic::clamp_night_k((k + 50) / 100 * 100);
        }
        if c.evening.from_min == c.evening.morning_min {
            // the same time would mean evening 24 hours a day (cannot happen with the ranges, kept as a guard)
            let p = EveningSettings::default();
            c.evening.from_min = p.from_min;
            c.evening.morning_min = p.morning_min;
        }
        Some((c, bad))
    }
}

/// `config.json` -> `config.corrupt.json` (name of a renamed corrupt file next to the original).
/// An older corrupt file is never overwritten: the next free name is `config.corrupt.1.json`, `.2`, ...
pub fn corrupt_path(path: &Path) -> PathBuf {
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "config".into());
    let first = path.with_file_name(format!("{stem}.corrupt.json"));
    if !first.exists() {
        return first;
    }
    (1u32..10_000).map(|i| path.with_file_name(format!("{stem}.corrupt.{i}.json"))).find(|p| !p.exists()).unwrap_or(first)
}

/// Write through a temporary file, `sync_all` and rename (no half or empty file after a crash or power loss).
/// On any error the target file stays as it was and the temporary file is removed.
pub fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(p) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(p)?;
    }
    let name = path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = path.with_file_name(format!("{name}.{}.tmp", std::process::id()));
    let res = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res
}

/// File content: Ok(None) = no file (first run), Err = it exists but cannot be read.
fn read_file(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(b) => Ok(Some(b)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Loads the settings; a corrupt file is renamed to `config.corrupt.json` and defaults are returned.
/// A read error (file locked) is not a first run: defaults only in memory, the file stays.
pub fn load(path: &Path) -> (Config, Loaded) {
    let b = match read_file(path) {
        Ok(Some(b)) => b,
        Ok(None) => return (Config::default(), Loaded::New),
        Err(_) => return (Config::default(), Loaded::Error),
    };
    match std::str::from_utf8(&b).ok().and_then(Config::from_json) {
        Some(n) => (n, Loaded::Ok),
        None => {
            let _ = std::fs::rename(path, corrupt_path(path));
            (Config::default(), Loaded::Corrupt)
        }
    }
}

/// Saves the settings. Keys that this version does not know stay in the file in their order (also inside known
/// objects). A file that exists but cannot be read is not overwritten (error); a file that is not a JSON object
/// is renamed to `config.corrupt.json` first.
pub fn save(path: &Path, c: &Config) -> std::io::Result<()> {
    let new = c.to_j();
    let merged = match read_file(path)? {
        None => new,
        Some(b) => match std::str::from_utf8(&b).ok().and_then(|t| json::parse(t.trim_start_matches('\u{feff}'))) {
            Some(old @ J::Obj(_)) => json::merge(&old, &new),
            _ => {
                std::fs::rename(path, corrupt_path(path))?;
                new
            }
        },
    };
    write_atomic(path, &json::write(&merged))
}

// --- Monitor identity in the config ---

/// Pairs config levels with monitors (`(model, position)` in layout order, left to right, top to bottom).
/// (1) model and position match; (2) otherwise the same model and the same order among monitors of that model;
/// (3) otherwise only the position, if the level has no model. Each level is used at most once; unpaired levels are ignored.
pub fn match_monitors(levels: &[MorningLevel], monitors: &[(String, String)]) -> Vec<Option<usize>> {
    let mut out: Vec<Option<usize>> = vec![None; monitors.len()];
    let mut used = vec![false; levels.len()];
    let eq = |a: &Option<String>, b: &str| a.as_deref().is_some_and(|a| a.eq_ignore_ascii_case(b));
    for (i, (model, pos)) in monitors.iter().enumerate() {
        if let Some(k) = (0..levels.len()).find(|&k| !used[k] && eq(&levels[k].model, model) && eq(&levels[k].position, pos)) {
            out[i] = Some(k);
            used[k] = true;
        }
    }
    for (i, (model, _)) in monitors.iter().enumerate() {
        if out[i].is_some() || model.is_empty() {
            continue;
        }
        // order of this monitor among monitors of the same model, and the same order among the levels with that model
        let nth = monitors[..i].iter().filter(|(m, _)| m.eq_ignore_ascii_case(model)).count();
        let candidates: Vec<usize> = (0..levels.len()).filter(|&k| eq(&levels[k].model, model)).collect();
        if let Some(&k) = candidates.get(nth).filter(|&&k| !used[k]) {
            out[i] = Some(k);
            used[k] = true;
        }
    }
    for (i, (_, pos)) in monitors.iter().enumerate() {
        if out[i].is_some() {
            continue;
        }
        if let Some(k) = (0..levels.len()).find(|&k| !used[k] && levels[k].model.is_none() && eq(&levels[k].position, pos)) {
            out[i] = Some(k);
            used[k] = true;
        }
    }
    out
}

/// Morning percent of every monitor from the config (None = no level for it).
pub fn morning_percents(levels: &[MorningLevel], monitors: &[(String, String)]) -> Vec<Option<i32>> {
    match_monitors(levels, monitors).into_iter().map(|k| k.map(|k| levels[k].percent)).collect()
}

/// Sets the morning level of monitor `index` (from the settings window): the paired entry changes, otherwise a new
/// entry with model and position is added. Entries of other (maybe unplugged) monitors stay.
pub fn set_morning_level(levels: &mut Vec<MorningLevel>, monitors: &[(String, String)], index: usize, percent: i32) {
    let Some((model, pos)) = monitors.get(index) else { return };
    let percent = percent.clamp(MIN, MAX);
    match match_monitors(levels, monitors).get(index).copied().flatten() {
        Some(k) => levels[k].percent = percent,
        None => levels.push(MorningLevel { model: (!model.is_empty()).then(|| model.clone()), position: Some(pos.clone()), percent }),
    }
}

// --- Evening state ---

fn opt_num(d: Option<i64>) -> J {
    d.map(num).unwrap_or(J::Null)
}

pub fn state_to_json(s: &EveningState) -> String {
    let field = |v: &[(String, i32)]| J::Arr(v.iter().map(|(id, j)| obj(vec![("id", J::Str(id.clone())), ("brightness", num(*j as i64))])).collect());
    let mut v = vec![
        ("version", num(1)),
        ("day", opt_num(s.day)),
        ("before_evening", field(&s.before_evening)),
        ("manual", J::Bool(s.manual)),
        ("skip_tonight", opt_num(s.skip_tonight)),
        ("done_days", opt_num(s.done_days)),
        ("day_levels", field(&s.day_levels)),
    ];
    if let Some(n) = s.night {
        v.push(("night", obj(vec![("manual", n.manual.map(J::Bool).unwrap_or(J::Null)), ("until", opt_num(n.until))])));
    }
    json::write(&obj(v))
}

pub fn state_from_json(t: &str) -> Option<EveningState> {
    let j = json::parse(t.trim_start_matches('\u{feff}'))?;
    if !matches!(j, J::Obj(_)) {
        return None;
    }
    let day = |k: &str| j.get(k).n().map(|v| v as i64);
    let field = |k: &str| -> Vec<(String, i32)> {
        j.get(k).arr().iter().filter_map(|x| Some((x.get("id").s()?.to_string(), (x.get("brightness").n()? as i32).clamp(MIN, MAX)))).collect()
    };
    let nc = j.get("night");
    let night = matches!(nc, J::Obj(_)).then(|| NightState {
        manual: match nc.get("manual") {
            J::Bool(b) => Some(*b),
            _ => None,
        },
        until: nc.get("until").n().map(|v| v as i64),
    });
    Some(EveningState {
        day: day("day"),
        before_evening: field("before_evening"),
        manual: j.get("manual").as_bool(),
        skip_tonight: day("skip_tonight"),
        done_days: day("done_days"),
        day_levels: field("day_levels"),
        night,
    })
}

/// Evening state; missing file = empty state (New). A corrupt or unreadable file = empty state
/// (Corrupt, a corrupt file is renamed to `state.corrupt.json`); `initial_state` then skips the running evening.
pub fn load_state(path: &Path) -> (EveningState, Loaded) {
    match read_file(path) {
        Ok(None) => (EveningState::default(), Loaded::New),
        Err(_) => (EveningState::default(), Loaded::Error),
        Ok(Some(b)) => match std::str::from_utf8(&b).ok().and_then(state_from_json) {
            Some(s) => (s, Loaded::Ok),
            None => {
                let _ = std::fs::rename(path, corrupt_path(path));
                (EveningState::default(), Loaded::Corrupt)
            }
        },
    }
}

/// Evening state after start. First run, corrupt settings or a corrupt or unreadable state during the evening:
/// the running evening is skipped (a new one would store maybe already dimmed values as the pre-evening brightness and it would suddenly drop).
pub fn initial_state(mut state: EveningState, settings: Loaded, state_loaded: Loaded, t: i64, n: &EveningSettings) -> EveningState {
    let new_config = matches!(settings, Loaded::New | Loaded::Corrupt);
    let bad_state = matches!(state_loaded, Loaded::Corrupt | Loaded::Error);
    if new_config || bad_state {
        if let Some(d) = crate::logic::evening_at(t, n) {
            state.skip_tonight = Some(d);
        }
    }
    // night light: a state without it (first run of this version) during the evening skips this evening
    state.night = Some(crate::logic::initial_night(state.night, t, n));
    state
}

pub fn save_state(path: &Path, s: &EveningState) -> std::io::Result<()> {
    write_atomic(path, &state_to_json(s))
}

// --- Paths ---

/// Data folder: `%APPDATA%\dimlark`, without APPDATA `%USERPROFILE%\AppData\Roaming\dimlark`, without both None
/// (the app then keeps its settings only in memory and writes nothing).
pub fn data_dir_from(appdata: Option<std::ffi::OsString>, userprofile: Option<std::ffi::OsString>) -> Option<PathBuf> {
    let base = appdata
        .filter(|a| !a.is_empty())
        .map(PathBuf::from)
        .or_else(|| userprofile.filter(|u| !u.is_empty()).map(|u| PathBuf::from(u).join("AppData").join("Roaming")))?;
    Some(base.join(APP_DIR))
}

pub fn data_dir() -> Option<PathBuf> {
    data_dir_from(std::env::var_os("APPDATA"), std::env::var_os("USERPROFILE"))
}

/// Path of the config file: `--config <file>` (made absolute; state.json and log.txt go to the same folder),
/// otherwise `config.json` in the data folder.
pub fn config_path(explicit: Option<&Path>) -> Option<PathBuf> {
    match explicit {
        Some(p) => Some(std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf())),
        None => data_dir().map(|d| d.join(CONFIG_FILE)),
    }
}

// --- --check-config ---

/// Monitors for `--check-monitors`: a JSON array of `{"model", "x", "y", "width", "height", "primary"}`.
pub fn monitors_from_json(t: &str) -> Option<Vec<(String, String)>> {
    let j = json::parse(t.trim_start_matches('\u{feff}'))?;
    let arr = match &j {
        J::Arr(a) => a,
        _ => return None,
    };
    let mut models = Vec::new();
    let mut layouts = Vec::new();
    for m in arr {
        let n = |k: &str| m.get(k).n().map(|v| v as i32);
        models.push(m.get("model").s().unwrap_or("").to_string());
        layouts.push(crate::monitors::Layout { x: n("x")?, y: n("y")?, w: n("width")?, h: n("height")?, primary: m.get("primary").as_bool() });
    }
    let pos = crate::monitors::positions_by_layout(&layouts);
    Some(models.into_iter().zip(pos).collect())
}

/// Report of `--check-config`: loaded values, bad items and the pairing for the given monitors. Reads only, writes nothing.
/// Returns the lines and whether everything was fine (file read, a JSON object, no bad item).
pub fn check_report(config: &Path, monitors: Option<&str>) -> (Vec<String>, bool) {
    let mut out = vec![format!("config: {}", config.display())];
    let text = match std::fs::read(config) {
        Ok(b) => String::from_utf8_lossy(&b).into_owned(),
        Err(e) => {
            out.push(format!("error: cannot read the file: {e}"));
            return (out, false);
        }
    };
    let Some((c, bad)) = Config::from_json_report(&text) else {
        out.push("error: not a JSON object".into());
        return (out, false);
    };
    let hk: Vec<String> = HOTKEY_KEYS.iter().zip(&c.hotkeys).map(|(k, h)| format!("{k}={}", h.text())).collect();
    out.push(format!("language: {}", c.language));
    out.push(format!("start_with_windows: {}", c.start_with_windows));
    out.push(format!("wheel_step: {}", c.step));
    out.push(format!("hotkeys: {}", hk.join(", ")));
    let e = &c.evening;
    out.push(format!("evening: enabled={} start={} target={} fade_minutes={}", e.enabled, time_text(e.from_min), e.target, e.fade_min));
    out.push(format!("morning: time={} levels={}", time_text(e.morning_min), c.morning_levels.len()));
    out.push(format!("night_light: auto={} temperature={}", c.night.auto, c.night.k));
    out.push(format!("bad items: {}", bad.len()));
    for b in &bad {
        out.push(format!("  bad: {b}"));
    }
    let mut ok = bad.is_empty();
    if let Some(t) = monitors {
        match monitors_from_json(t) {
            Some(m) => {
                let p = morning_percents(&c.morning_levels, &m);
                for (i, ((model, pos), v)) in m.iter().zip(&p).enumerate() {
                    let v = v.map(|v| format!("{v}%")).unwrap_or_else(|| "no level".into());
                    out.push(format!("monitor {}: {model} {pos} -> {v}", i + 1));
                }
                let all: Vec<String> = p.iter().map(|v| v.map(|v| v.to_string()).unwrap_or_else(|| "?".into())).collect();
                out.push(format!("morning levels: {}", all.join("/")));
            }
            None => {
                out.push("error: monitors file is not a valid array".into());
                ok = false;
            }
        }
    }
    (out, ok)
}

#[cfg(test)]
pub(crate) fn test_dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join("dimlark-tests").join(name);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotkeys_text_and_parsing() {
        assert_eq!(DEFAULT_HOTKEYS[0].text(), "Ctrl+Alt+PgUp");
        assert_eq!(DEFAULT_HOTKEYS[3].parts(), vec!["Ctrl", "Alt", "Shift", "PgDn"]);
        assert_eq!(DEFAULT_HOTKEYS[4].text(), "Ctrl+Alt+Home");
        for s in DEFAULT_HOTKEYS {
            assert_eq!(Hotkey::parse(&s.text()), Some(s));
        }
        assert_eq!(Hotkey::parse("ctrl + alt + pgdn"), Some(DEFAULT_HOTKEYS[1]));
        assert_eq!(Hotkey::parse("Win+Shift+B"), Some(Hotkey::new(MOD_WIN | MOD_SHIFT, 0x42)));
        assert_eq!(Hotkey::parse("Ctrl+F5"), Some(Hotkey::new(MOD_CONTROL, 0x74)));
        assert_eq!(Hotkey::parse("PgUp"), None, "no modifier");
        assert_eq!(Hotkey::parse("Ctrl+Shift"), None);
        assert_eq!(Hotkey::parse("Ctrl+Something"), None);
        assert_eq!(Hotkey::parse("Hyper+A"), None);
        assert_eq!(Hotkey::parse("Ctrl+0xFF"), Some(Hotkey::new(MOD_CONTROL, 0xFF)));
        assert_eq!(Hotkey::NONE.text(), "");
    }

    #[test]
    fn times() {
        assert_eq!(parse_time("20:30"), Some(1230));
        assert_eq!(parse_time("7:00"), Some(420));
        assert_eq!(parse_time("24:00"), None);
        assert_eq!(parse_time("7:5x"), None);
    }

    /// Defaults for anyone: evening, morning return, automatic night light and start with Windows are off.
    #[test]
    fn defaults_for_anyone() {
        let c = Config::default();
        assert!(!c.evening.enabled && !c.night.auto && !c.start_with_windows);
        assert!(c.morning_levels.is_empty());
        assert_eq!((c.language.as_str(), c.step, c.evening.fade_min, c.night.k), ("auto", 5, 20, 4000));
        assert_eq!((time_text(c.evening.from_min), c.evening.target, time_text(c.evening.morning_min)), ("20:30".into(), 30, "7:00".into()));
        // an empty object gives the defaults without a bad item
        assert_eq!(Config::from_json_report("{}"), Some((Config::default(), Vec::new())));
        // the documented example parses back to the defaults
        let doc = Config::default().to_json();
        assert_eq!(Config::from_json_report(&doc), Some((Config::default(), Vec::new())));
        let j = json::parse(&doc).unwrap();
        assert_eq!(j.get("version").n(), Some(1.0));
        assert_eq!(j.get("hotkeys").get("night_light").s(), Some("Ctrl+Alt+End"));
        assert_eq!(j.get("morning").get("levels").arr().len(), 0);
    }

    #[test]
    fn config_round_trip() {
        let d = test_dir("config");
        let c = d.join("config.json");
        let (n, state) = load(&c);
        assert_eq!(state, Loaded::New);
        assert_eq!(n, Config::default());
        let mut n2 = Config { language: "sk".into(), step: 10, ..Config::default() };
        n2.evening = EveningSettings { enabled: true, from_min: 21 * 60, target: 40, morning_min: 6 * 60 + 30, fade_min: 35 };
        n2.start_with_windows = true;
        n2.night = NightSettings { auto: true, k: 3400 };
        n2.hotkeys[HK_EVENING] = Hotkey::parse("Ctrl+Alt+End").unwrap();
        n2.hotkeys[HK_NIGHT] = Hotkey::NONE;
        n2.morning_levels = vec![
            MorningLevel { model: Some("Studio 27".into()), position: Some("main".into()), percent: 70 },
            MorningLevel { model: None, position: Some("left".into()), percent: 0 },
        ];
        save(&c, &n2).unwrap();
        let leftovers: Vec<_> = std::fs::read_dir(&d).unwrap().filter_map(|e| e.ok()).filter(|e| e.file_name().to_string_lossy().ends_with(".tmp")).collect();
        assert!(leftovers.is_empty(), "no temporary file left");
        let (n3, state) = load(&c);
        assert_eq!(state, Loaded::Ok);
        assert_eq!(n3, n2);
        // compared after parsing, not by lines (independent of line ends)
        let j = json::parse(&std::fs::read_to_string(&c).unwrap()).unwrap();
        assert_eq!(j.get("hotkeys").get("evening").s(), Some("Ctrl+Alt+End"));
        assert_eq!(j.get("hotkeys").get("night_light").s(), Some(""));
        assert_eq!(j.get("evening").get("start").s(), Some("21:00"));
        assert_eq!(j.get("evening").get("fade_minutes").n(), Some(35.0));
        // the same file with CRLF line ends reads the same
        let crlf = std::fs::read_to_string(&c).unwrap().replace('\n', "\r\n");
        assert_eq!(Config::from_json(&crlf), Some(n2));
    }

    /// Write, add unknown keys by hand, save from the window: the unknown keys stay in their order.
    #[test]
    fn unknown_keys_stay() {
        let d = test_dir("unknown");
        let c = d.join("config.json");
        save(&c, &Config::default()).unwrap();
        let hand = "{\r\n  \"my_note\": \"keep me\",\r\n  \"version\": 1,\r\n  \"evening\": { \"enabled\": true, \"future\": [1, 2] },\r\n  \"wheel_step\": 2\r\n}\r\n";
        std::fs::write(&c, hand).unwrap();
        let (mut n, st) = load(&c);
        assert_eq!(st, Loaded::Ok);
        assert!(n.evening.enabled);
        assert_eq!(n.step, 2);
        n.step = 20;
        save(&c, &n).unwrap();
        let j = json::parse(&std::fs::read_to_string(&c).unwrap()).unwrap();
        let J::Obj(keys) = &j else { panic!("object") };
        let names: Vec<&str> = keys.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(&names[..4], &["my_note", "version", "evening", "wheel_step"], "order of the hand-written file stays");
        assert_eq!(j.get("my_note").s(), Some("keep me"));
        assert_eq!(j.get("evening").get("future").arr().len(), 2);
        assert_eq!(j.get("wheel_step").n(), Some(20.0));
        assert_eq!(load(&c), (n, Loaded::Ok));
    }

    /// Morning levels the app cannot read (no percent, out of range, no model nor position) survive a save from the
    /// window: a changed level is written, the unreadable items stay as they were.
    #[test]
    fn unreadable_levels_are_kept() {
        let d = test_dir("kept-levels");
        let c = d.join("config.json");
        let hand = "{\"morning\": {\"time\": \"7:00\", \"levels\": [{\"model\": \"A\", \"position\": \"left\", \"percent\": 50},\r\n {\"model\": \"B\", \"position\": \"main\"}, {\"model\": \"C\", \"percent\": 140, \"note\": \"x\"}, {\"percent\": 30}]}}";
        std::fs::write(&c, hand).unwrap();
        let (mut n, st) = load(&c);
        assert_eq!(st, Loaded::Ok);
        assert_eq!((n.morning_levels.len(), n.kept_levels.len()), (1, 3));
        set_morning_level(&mut n.morning_levels, &[("A".into(), "left".into()), ("B".into(), "main".into())], 0, 60);
        set_morning_level(&mut n.morning_levels, &[("A".into(), "left".into()), ("B".into(), "main".into())], 1, 80);
        save(&c, &n).unwrap();
        let j = json::parse(&std::fs::read_to_string(&c).unwrap()).unwrap();
        let levels = j.get("morning").get("levels").arr();
        assert_eq!(levels.len(), 5, "{levels:?}");
        assert_eq!((levels[0].get("model").s(), levels[0].get("percent").n()), (Some("A"), Some(60.0)));
        assert_eq!((levels[1].get("model").s(), levels[1].get("percent").n()), (Some("B"), Some(80.0)));
        assert_eq!(levels[2].get("model").s(), Some("B"));
        assert_eq!(levels[2].get("percent"), &J::Null, "the item without a percent is still there");
        assert_eq!(levels[3].get("note").s(), Some("x"));
        assert_eq!(levels[4].get("percent").n(), Some(30.0));
        // a second load and save changes nothing
        let (n2, _) = load(&c);
        save(&c, &n2).unwrap();
        assert_eq!(json::parse(&std::fs::read_to_string(&c).unwrap()).unwrap(), j);
    }

    #[test]
    fn corrupt_file() {
        let d = test_dir("corrupt");
        let c = d.join("config.json");
        std::fs::write(&c, "{\"wheel_step\": 10, \"evening\": {").unwrap();
        let (n, state) = load(&c);
        assert_eq!(state, Loaded::Corrupt);
        assert_eq!(n, Config::default());
        assert!(!c.exists());
        assert!(d.join("config.corrupt.json").exists());
        // binary nonsense and an array instead of an object
        std::fs::write(&c, [0xFFu8, 0xFE, 0x00]).unwrap();
        assert_eq!(load(&c).1, Loaded::Corrupt);
        std::fs::write(&c, "[1,2]").unwrap();
        assert_eq!(load(&c).1, Loaded::Corrupt);
        // older corrupt files are kept, each next one gets a number
        assert_eq!(std::fs::read_to_string(d.join("config.corrupt.json")).unwrap(), "{\"wheel_step\": 10, \"evening\": {");
        assert_eq!(std::fs::read(d.join("config.corrupt.1.json")).unwrap(), [0xFFu8, 0xFE, 0x00]);
        assert_eq!(std::fs::read_to_string(d.join("config.corrupt.2.json")).unwrap(), "[1,2]");
    }

    /// Ranges: a bad item gets its default and is reported, the rest stays.
    #[test]
    fn ranges() {
        let t = r#"{"language": "de", "wheel_step": 7, "start_with_windows": "yes",
            "hotkeys": {"evening": "Alt", "all_brighter": "Ctrl+F5"},
            "evening": {"enabled": true, "start": "17:30", "target": 150, "fade_minutes": 61},
            "morning": {"time": "10:30", "levels": [{"model": "A", "percent": 101}, {"percent": 50}, {"position": "Left", "percent": 40}]},
            "night_light": {"auto": "on", "temperature": 2600}}"#;
        let (c, bad) = Config::from_json_report(t).unwrap();
        let d = Config::default();
        assert_eq!((c.language.as_str(), c.step, c.start_with_windows), ("auto", 5, false));
        assert_eq!(c.hotkeys[HK_EVENING], DEFAULT_HOTKEYS[HK_EVENING]);
        assert_eq!(c.hotkeys[HK_ALL_UP], Hotkey::new(MOD_CONTROL, 0x74));
        assert!(c.evening.enabled);
        assert_eq!((c.evening.from_min, c.evening.target, c.evening.fade_min, c.evening.morning_min), (d.evening.from_min, 30, 20, 420));
        assert_eq!(c.morning_levels, vec![MorningLevel { model: None, position: Some("left".into()), percent: 40 }]);
        assert_eq!(c.night, d.night);
        for k in [
            "language",
            "wheel_step",
            "start_with_windows",
            "hotkeys.evening",
            "evening.start",
            "evening.target",
            "evening.fade_minutes",
            "morning.time",
            "morning.levels[0]",
            "morning.levels[1]",
            "night_light.auto",
            "night_light.temperature",
        ] {
            assert!(bad.iter().any(|b| b == k), "{k} in {bad:?}");
        }
        assert_eq!(bad.len(), 12);
        // edges are allowed; 6500 K is clamped to 6400 K, temperatures round to 100 K
        let (c, bad) = Config::from_json_report(
            r#"{"wheel_step": 20, "evening": {"start": "23:30", "target": 0, "fade_minutes": 5}, "morning": {"time": "5:00"}, "night_light": {"temperature": 6500}}"#,
        )
        .unwrap();
        assert!(bad.is_empty(), "{bad:?}");
        assert_eq!((c.step, c.evening.from_min, c.evening.target, c.evening.fade_min, c.evening.morning_min, c.night.k), (20, 1410, 0, 5, 300, 6400));
        assert_eq!(Config::from_json(r#"{"night_light": {"temperature": 3449}}"#).unwrap().night.k, 3400);
    }

    #[test]
    fn evening_state_survives_restart() {
        let d = test_dir("state");
        let c = d.join("state.json");
        assert_eq!(load_state(&c), (EveningState::default(), Loaded::New));
        let s = EveningState {
            day: Some(20_794),
            before_evening: vec![(r"\\?\DISPLAY#ABC1234#5&1a2b3c&0&UID1#{e6f07b5f}".into(), 76), ("b\"c".into(), 57)],
            manual: true,
            skip_tonight: None,
            done_days: Some(20_793),
            day_levels: vec![(r"\\?\DISPLAY#ABC1234#5&1a2b3c&0&UID1#{e6f07b5f}".into(), 76), ("x".into(), 0)],
            night: Some(NightState { manual: Some(true), until: None }),
        };
        save_state(&c, &s).unwrap();
        assert_eq!(load_state(&c), (s, Loaded::Ok));
        let j = json::parse(&std::fs::read_to_string(&c).unwrap()).unwrap();
        assert_eq!(j.get("version").n(), Some(1.0));
        assert_eq!(j.get("before_evening").arr()[0].get("brightness").n(), Some(76.0));
        std::fs::write(&c, "nonsense").unwrap();
        assert_eq!(load_state(&c), (EveningState::default(), Loaded::Corrupt));
        assert!(d.join("state.corrupt.json").exists());
    }

    /// A state without day levels loads; day levels written to it apply after a restart; values are clamped.
    #[test]
    fn state_without_and_with_day_levels() {
        let old = "{\n  \"day\": 20794,\n  \"before_evening\": [\n    { \"id\": \"a\", \"brightness\": 100 }\n  ],\n  \"manual\": true\n}\n";
        let s = state_from_json(old).unwrap();
        assert_eq!((s.day, s.manual, s.before_evening.len(), s.day_levels.len(), s.night), (Some(20_794), true, 1, 0, None));
        let mut s2 = s.clone();
        s2.day_levels = vec![("a".into(), 57)];
        let t = state_to_json(&s2);
        assert_eq!(json::parse(&t).unwrap().get("day_levels").arr()[0].get("brightness").n(), Some(57.0));
        assert_eq!(state_from_json(&t), Some(s2));
        assert_eq!(
            state_from_json("{\"day_levels\": [{\"id\": \"a\", \"brightness\": 140}, {\"id\": \"b\", \"brightness\": -4}]}").unwrap().day_levels,
            vec![("a".into(), 100), ("b".into(), 0)]
        );
        assert_eq!(state_from_json("[1]"), None);
    }

    /// A locked settings file is not a first run and must not be overwritten, not even by saving from the window.
    #[test]
    fn locked_config_is_not_new() {
        use std::os::windows::fs::OpenOptionsExt;
        let d = test_dir("locked");
        let c = d.join("config.json");
        let n = Config { step: 10, ..Config::default() };
        save(&c, &n).unwrap();
        let original = std::fs::read(&c).unwrap();
        {
            let _lock = std::fs::OpenOptions::new().read(true).share_mode(0).open(&c).unwrap();
            let (n2, state) = load(&c);
            assert_ne!(state, Loaded::New, "a locked file is not a first run");
            assert_eq!(state, Loaded::Error);
            assert_eq!(n2, Config::default());
            let (_, st) = load_state(&d.join("config.json"));
            assert_eq!(st, Loaded::Error);
            assert!(save(&c, &Config::default()).is_err(), "saving fails instead of overwriting");
        }
        assert_eq!(std::fs::read(&c).unwrap(), original, "file stayed");
        assert_eq!(load(&c), (n, Loaded::Ok));
        let leftovers = std::fs::read_dir(&d).unwrap().filter_map(|e| e.ok()).filter(|e| e.file_name().to_string_lossy().ends_with(".tmp")).count();
        assert_eq!(leftovers, 0);
    }

    /// An empty state file during the evening (power loss) does not start a new evening.
    #[test]
    fn corrupt_state_evening_does_not_start() {
        use crate::logic::{plan, Step};
        let d = test_dir("empty-state");
        let c = d.join("state.json");
        std::fs::write(&c, "").unwrap();
        let (s, loaded) = load_state(&c);
        assert_eq!(loaded, Loaded::Corrupt);
        let n = EveningSettings::default();
        let t = 20_794 * 86_400 + 22 * 3600;
        let s = initial_state(s, Loaded::Ok, loaded, t, &n);
        assert_eq!(plan(t, &n, &s), Step::Nothing, "not Start");
        // an intact state with skip_tonight from the first run stays (a restart after midnight does not dim)
        let ok = EveningState { skip_tonight: Some(20_794), ..Default::default() };
        let t2 = 20_795 * 86_400 + 15 * 60;
        let s2 = initial_state(ok.clone(), Loaded::Ok, Loaded::Ok, t2, &n);
        assert_eq!(EveningState { night: None, ..s2.clone() }, ok);
        assert_eq!(plan(t2, &n, &s2), Step::Nothing);
        // a state without night light at night: night light off until morning (first run of a new version at 0:15)
        assert_eq!(s2.night, Some(NightState { manual: Some(false), until: Some(20_795 * 86_400 + 7 * 3600) }));
        // a stored night light state stays
        let s3 = initial_state(s2.clone(), Loaded::Ok, Loaded::Ok, t2 + 60, &n);
        assert_eq!(s3, s2);
    }

    /// Night light: settings, hotkey Ctrl+Alt+End and the state file.
    #[test]
    fn night_light_settings_and_hotkey() {
        assert_eq!(DEFAULT_HOTKEYS[HK_NIGHT].text(), "Ctrl+Alt+End");
        assert_eq!(DEFAULT_HOTKEYS[HK_NIGHT].parts(), vec!["Ctrl", "Alt", "End"]);
        assert_eq!(Hotkey::parse("ctrl+alt+end"), Some(DEFAULT_HOTKEYS[HK_NIGHT]));
        for (i, s) in DEFAULT_HOTKEYS.iter().enumerate() {
            assert!(i == HK_NIGHT || *s != DEFAULT_HOTKEYS[HK_NIGHT]);
        }
        let z = Config::from_json("{\"night_light\": {\"temperature\": 900, \"auto\": \"yes\"}}").unwrap();
        assert_eq!(z.night, Config::default().night);
        let s = EveningState { night: Some(NightState { manual: Some(false), until: Some(1_796_000_000) }), ..Default::default() };
        let j = state_to_json(&s);
        let v = json::parse(&j).unwrap();
        assert_eq!(v.get("night").get("manual"), &J::Bool(false));
        assert_eq!(v.get("night").get("until").n(), Some(1_796_000_000.0));
        assert_eq!(state_from_json(&j), Some(s));
        let s = EveningState { night: Some(NightState::default()), ..Default::default() };
        assert_eq!(state_from_json(&state_to_json(&s)), Some(s));
    }

    /// The same evening and morning time does not give a permanent evening.
    #[test]
    fn same_time_evening_and_morning() {
        let n = Config::from_json("{\"evening\": {\"start\": \"7:00\"}, \"morning\": {\"time\": \"7:00\"}}").unwrap();
        assert_ne!(n.evening.from_min, n.evening.morning_min);
    }

    #[test]
    fn data_dir_never_old_app_or_fixed_user() {
        use std::ffi::OsString;
        let d = data_dir_from(Some(OsString::from(r"X:\Roaming")), None).unwrap();
        assert_eq!(d, PathBuf::from(r"X:\Roaming\dimlark"));
        let d = data_dir_from(None, Some(OsString::from(r"X:\Home"))).unwrap();
        assert_eq!(d, PathBuf::from(r"X:\Home\AppData\Roaming\dimlark"));
        assert_eq!(data_dir_from(None, None), None);
        assert_eq!(data_dir_from(Some(OsString::new()), Some(OsString::new())), None);
        if let Some(d) = data_dir() {
            assert!(d.ends_with(APP_DIR));
            assert!(d.components().all(|c| !c.as_os_str().eq_ignore_ascii_case(concat!("j", "as"))), "{}", d.display());
        }
        assert!(test_dir("probe").starts_with(std::env::temp_dir()));
    }

    #[test]
    fn config_path_option() {
        let p = config_path(Some(Path::new("portable\\my.json"))).unwrap();
        assert!(p.is_absolute(), "{}", p.display());
        assert!(p.ends_with(r"portable\my.json"));
        assert_eq!(corrupt_path(&p).file_name().unwrap(), "my.corrupt.json");
        if let Some(p) = config_path(None) {
            assert!(p.ends_with(r"dimlark\config.json"));
        }
        // --config to a missing file: defaults, nothing is created by loading
        let d = test_dir("config-option");
        let c = d.join("sub").join("portable.json");
        assert_eq!(load(&c), (Config::default(), Loaded::New));
        assert!(!c.exists() && !d.join("sub").exists());
        save(&c, &Config::default()).unwrap();
        assert!(c.exists());
    }

    fn mons(v: &[(&str, &str)]) -> Vec<(String, String)> {
        v.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    fn lvl(model: Option<&str>, pos: Option<&str>, percent: i32) -> MorningLevel {
        MorningLevel { model: model.map(Into::into), position: pos.map(Into::into), percent }
    }

    #[test]
    fn match_exact_model_and_position() {
        let l = [lvl(Some("B"), Some("main"), 76), lvl(Some("A"), Some("left"), 57)];
        assert_eq!(morning_percents(&l, &mons(&[("A", "left"), ("B", "main")])), vec![Some(57), Some(76)]);
    }

    #[test]
    fn match_two_monitors_of_the_same_model() {
        let l = [lvl(Some("V"), Some("top"), 66), lvl(Some("V"), Some("main"), 76)];
        assert_eq!(morning_percents(&l, &mons(&[("V", "top"), ("V", "main")])), vec![Some(66), Some(76)]);
        // positions do not match any more (layout changed): order among monitors of the model
        assert_eq!(morning_percents(&l, &mons(&[("V", "left"), ("V", "right")])), vec![Some(66), Some(76)]);
    }

    #[test]
    fn match_after_primary_swap() {
        // the former main monitor is now right, the former right one is main: model and position still win
        let l = [lvl(Some("A"), Some("main"), 70), lvl(Some("B"), Some("right"), 40)];
        assert_eq!(morning_percents(&l, &mons(&[("B", "main"), ("A", "left")])), vec![Some(40), Some(70)]);
    }

    #[test]
    fn match_unplugged_monitor_is_ignored_and_kept() {
        let mut l = vec![lvl(Some("A"), Some("left"), 57), lvl(Some("Gone"), Some("right"), 20)];
        let m = mons(&[("A", "left"), ("C", "main")]);
        assert_eq!(morning_percents(&l, &m), vec![Some(57), None]);
        set_morning_level(&mut l, &m, 1, 80);
        set_morning_level(&mut l, &m, 0, 60);
        assert_eq!(l, vec![lvl(Some("A"), Some("left"), 60), lvl(Some("Gone"), Some("right"), 20), lvl(Some("C"), Some("main"), 80)]);
    }

    #[test]
    fn match_missing_model() {
        let l = [lvl(None, Some("left"), 10), lvl(None, Some("main"), 90)];
        assert_eq!(morning_percents(&l, &mons(&[("X", "left"), ("", "main"), ("Y", "top")])), vec![Some(10), Some(90), None]);
        // a level with a model does not pair by position alone
        let l = [lvl(Some("Other"), Some("main"), 50)];
        assert_eq!(morning_percents(&l, &mons(&[("X", "main")])), vec![None]);
    }

    #[test]
    fn check_report_reads_only() {
        let d = test_dir("check");
        let c = d.join("config.json");
        let n = Config { morning_levels: vec![lvl(Some("M1"), Some("left"), 57), lvl(Some("M2"), Some("main"), 76)], ..Config::default() };
        save(&c, &n).unwrap();
        let before = std::fs::read(&c).unwrap();
        let m = r#"[{"model": "M1", "x": -1920, "y": 0, "width": 1920, "height": 1080, "primary": false},
                    {"model": "M2", "x": 0, "y": 0, "width": 2560, "height": 1440, "primary": true}]"#;
        let (lines, ok) = check_report(&c, Some(m));
        assert!(ok, "{lines:?}");
        assert!(lines.iter().any(|l| l == "morning levels: 57/76"), "{lines:?}");
        assert!(lines.iter().any(|l| l == "bad items: 0"));
        assert_eq!(std::fs::read(&c).unwrap(), before);
        std::fs::write(&c, "{\"wheel_step\": 3}").unwrap();
        let (lines, ok) = check_report(&c, None);
        assert!(!ok && lines.iter().any(|l| l.contains("bad: wheel_step")), "{lines:?}");
        std::fs::write(&c, "nonsense").unwrap();
        assert!(!check_report(&c, None).1);
        assert!(c.exists(), "a corrupt file is not renamed by the check");
    }
}
