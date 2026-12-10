// Night light: dimlark switches the real Windows Night light (Settings > System > Display > Night light) instead of
// drawing its own warm filter. Windows keeps its state and settings in two binary registry values under
// HKCU\...\CloudStore\Store\DefaultAccount\Current (value "Data"); dimlark reads them and changes only two things:
// whether Night light is on (state, field 0) and its strength (settings, field 40, the same slider as in Windows).
// The schedule (settings, field 0) is only read and shown, never written. Keys are never created.
//
// Format (Bond Compact Binary v1 inside a CloudStore wrapper, measured on Windows 11 build 26300; sources in
// the research notes of the project):
//   wrapper: 43 42 01 00 0a 02 01 00 2a 06, varint stamp (unix seconds), 2a 2b 0e, varint N, N bytes inside, rest
//   inside:  43 42 01 00, fields up to STOP (00)
// Before every write the whole blob is decoded; a blob of another shape is never written. After a write it is read
// back and compared. The pure part (decode, encode) and NightLight over the Registry trait have tests with
// FakeRegistry; WinRegistry (advapi32) is used only in normal mode and by `--night-light-status` (read only).
//
// `--reset-colors` stays: it sets a linear colour ramp on all monitors (for anyone left with a warm ramp of 0.1.x).
use crate::ffi::{
    ws, DeleteDC, EnumDisplayMonitors, GetMonitorInfoW, PostMessageW, RegCloseKey, RegNotifyChangeKeyValue, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    BOOL, HDC, HKEY, HKEY_CURRENT_USER, HMONITOR, HWND, KEY_NOTIFY, KEY_READ, KEY_SET_VALUE, LPARAM, MONITORINFOEXW, RECT, REG_BINARY,
    REG_NOTIFY_CHANGE_LAST_SET,
};
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::rc::Rc;

/// Registry key of the Night light state (on or off).
pub const STATE_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\CloudStore\Store\DefaultAccount\Current\default$windows.data.bluelightreduction.bluelightreductionstate\windows.data.bluelightreduction.bluelightreductionstate";
/// Registry key of the Night light settings (schedule, strength).
pub const SETTINGS_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\CloudStore\Store\DefaultAccount\Current\default$windows.data.bluelightreduction.settings\windows.data.bluelightreduction.settings";
const VALUE: &str = "Data";
/// Windows Settings opened when Night light cannot be controlled.
pub const SETTINGS_URI: &str = "ms-settings:nightlight";

/// Strength 0 % = 6500 K, every percent 53 K warmer, 100 % = 1200 K (the strength slider of Windows).
const K_COOL: i32 = 6500;
const K_PER_PERCENT: i32 = 53;

/// Kelvin for a strength of 0 to 100 % (higher values count as 100).
pub fn k_from_strength(strength: u8) -> i32 {
    K_COOL - K_PER_PERCENT * strength.min(100) as i32
}

/// Strength 0 to 100 % for a temperature in kelvin (rounded, clamped).
pub fn strength_from_k(k: i32) -> u8 {
    ((K_COOL - k) as f64 / K_PER_PERCENT as f64).round().clamp(0.0, 100.0) as u8
}

// --- Bond Compact Binary v1: just enough to walk the fields and replace one without serialising the rest again ---

mod bond {
    pub const STOP: u8 = 0;
    pub const STOP_BASE: u8 = 1;
    pub const BOOL: u8 = 2;
    pub const UINT8: u8 = 3;
    pub const UINT16: u8 = 4;
    pub const UINT32: u8 = 5;
    pub const UINT64: u8 = 6;
    pub const STRING: u8 = 9;
    pub const STRUCT: u8 = 10;
    pub const LIST: u8 = 11;
    pub const INT8: u8 = 14;
    pub const INT16: u8 = 15;
    pub const INT32: u8 = 16;
    pub const INT64: u8 = 17;

    /// A field of a struct: id, type and byte ranges (header from `start`, value from `value` to `end`).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Field {
        pub id: u16,
        pub typ: u8,
        pub start: usize,
        pub value: usize,
        pub end: usize,
    }

    /// Unsigned LEB128 varint at `i`: (value, position after it).
    pub fn varint(b: &[u8], mut i: usize) -> Result<(u64, usize), String> {
        let mut n: u64 = 0;
        for shift in (0..64).step_by(7) {
            let Some(&x) = b.get(i) else { return Err(format!("varint cut off at byte {i}")) };
            i += 1;
            n |= ((x & 0x7F) as u64) << shift;
            if x & 0x80 == 0 {
                return Ok((n, i));
            }
        }
        Err(format!("varint longer than 10 bytes at byte {i}"))
    }

    pub fn put_varint(out: &mut Vec<u8>, mut n: u64) {
        loop {
            let x = (n & 0x7F) as u8;
            n >>= 7;
            if n == 0 {
                out.push(x);
                return;
            }
            out.push(x | 0x80);
        }
    }

    pub fn varint_bytes(n: u64) -> Vec<u8> {
        let mut v = Vec::new();
        put_varint(&mut v, n);
        v
    }

    pub fn zigzag_decode(z: u64) -> i64 {
        (z >> 1) as i64 ^ -((z & 1) as i64)
    }

    pub fn zigzag_encode(v: i64) -> u64 {
        ((v << 1) ^ (v >> 63)) as u64
    }

    fn byte(b: &[u8], i: usize) -> Result<u8, String> {
        b.get(i).copied().ok_or_else(|| format!("cut off at byte {i}"))
    }

    /// Position after a value of type `typ` that starts at `i`.
    fn skip(b: &[u8], i: usize, typ: u8, depth: u8) -> Result<usize, String> {
        // Lists in lists never reach the check in `fields`, so the depth is checked here too.
        if depth > 16 {
            return Err("values nested too deep".into());
        }
        match typ {
            BOOL | UINT8 | INT8 => byte(b, i).map(|_| i + 1),
            UINT16 | UINT32 | UINT64 | INT16 | INT32 | INT64 => varint(b, i).map(|(_, j)| j),
            STRING => {
                let (n, j) = varint(b, i)?;
                j.checked_add(n as usize).filter(|&e| e <= b.len()).ok_or_else(|| format!("string longer than the blob at byte {i}"))
            }
            STRUCT => fields(b, i, depth + 1).map(|(_, j)| j),
            LIST => {
                let t = byte(b, i)? & 0x1F;
                let (n, mut j) = varint(b, i + 1)?;
                if n > b.len() as u64 {
                    return Err(format!("list longer than the blob at byte {i}"));
                }
                for _ in 0..n {
                    j = skip(b, j, t, depth + 1)?;
                }
                Ok(j)
            }
            _ => Err(format!("unknown field type {typ} at byte {i}")),
        }
    }

    /// Fields of a struct starting at `i` (after a base struct, STOP_BASE, the derived fields follow), up to STOP:
    /// (fields, position after STOP).
    pub fn fields(b: &[u8], mut i: usize, depth: u8) -> Result<(Vec<Field>, usize), String> {
        if depth > 16 {
            return Err("structs nested too deep".into());
        }
        let mut out = Vec::new();
        loop {
            let start = i;
            let h = byte(b, i)?;
            i += 1;
            let typ = h & 0x1F;
            match typ {
                STOP => return Ok((out, i)),
                STOP_BASE => continue,
                _ => {}
            }
            let id = match h >> 5 {
                6 => {
                    i += 1;
                    byte(b, i - 1)? as u16
                }
                7 => {
                    i += 2;
                    u16::from_le_bytes([byte(b, i - 2)?, byte(b, i - 1)?])
                }
                n => n as u16,
            };
            let value = i;
            i = skip(b, i, typ, depth)?;
            out.push(Field { id, typ, start, value, end: i });
        }
    }
}

// --- CloudStore wrapper ---

const PREFIX: [u8; 10] = [0x43, 0x42, 0x01, 0x00, 0x0A, 0x02, 0x01, 0x00, 0x2A, 0x06];
const MIDDLE: [u8; 3] = [0x2A, 0x2B, 0x0E];
const INNER_HEADER: [u8; 4] = [0x43, 0x42, 0x01, 0x00];

/// A decoded blob: the stamp of the wrapper, the inside (with its header) and its fields, and the rest after it.
struct Blob<'a> {
    stamp: u64,
    inner: &'a [u8],
    fields: Vec<bond::Field>,
    rest: &'a [u8],
}

impl Blob<'_> {
    fn field(&self, id: u16) -> Option<bond::Field> {
        self.fields.iter().copied().find(|f| f.id == id)
    }

    /// A field dimlark changes: it may be missing, but it must not be there twice (a change would touch only one copy).
    fn field_once(&self, id: u16) -> Result<Option<bond::Field>, String> {
        if self.fields.iter().filter(|f| f.id == id).count() > 1 {
            return Err(format!("field {id} is there more than once"));
        }
        Ok(self.field(id))
    }
}

/// Decodes the whole blob; any other shape is an error (and nothing is written).
fn parse(b: &[u8]) -> Result<Blob<'_>, String> {
    if b.is_empty() {
        return Err("empty value".into());
    }
    if !b.starts_with(&PREFIX) {
        return Err("unknown header (another format)".into());
    }
    let (stamp, i) = bond::varint(b, PREFIX.len())?;
    if b.get(i..i + MIDDLE.len()) != Some(&MIDDLE[..]) {
        return Err(format!("no 2a 2b 0e at byte {i}"));
    }
    let (n, j) = bond::varint(b, i + MIDDLE.len())?;
    let end = j.checked_add(n as usize).filter(|&e| e <= b.len()).ok_or_else(|| format!("length {n} is larger than the value"))?;
    let inner = &b[j..end];
    if !inner.starts_with(&INNER_HEADER) {
        return Err("the inside does not start with 43 42 01 00".into());
    }
    let (fields, after) = bond::fields(inner, INNER_HEADER.len(), 0)?;
    if after != inner.len() {
        return Err(format!("{} bytes after the end of the struct", inner.len() - after));
    }
    Ok(Blob { stamp, inner, fields, rest: &b[end..] })
}

fn build(stamp: u64, inner: &[u8], rest: &[u8]) -> Vec<u8> {
    let mut v = PREFIX.to_vec();
    bond::put_varint(&mut v, stamp);
    v.extend_from_slice(&MIDDLE);
    bond::put_varint(&mut v, inner.len() as u64);
    v.extend_from_slice(inner);
    v.extend_from_slice(rest);
    v
}

/// The new stamp: now, but always above the old one (Windows takes only a newer value). A stamp at its maximum is refused.
fn next_stamp(old: u64, now_unix: u64) -> Result<u64, String> {
    old.checked_add(1).map(|n| now_unix.max(n)).ok_or_else(|| "the stamp is at its maximum".to_string())
}

/// `inner` with the value bytes of field `f` replaced.
fn with_value(inner: &[u8], f: bond::Field, value: &[u8]) -> Vec<u8> {
    [&inner[..f.value], value, &inner[f.end..]].concat()
}

// --- State and settings ---

/// Decoded state value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StateInfo {
    pub on: bool,
    pub stamp: u64,
    /// Field 20: FILETIME of the last change (None when the field is missing).
    pub filetime: Option<u64>,
}

/// Decoded settings value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SettingsInfo {
    /// Field 0: Windows turns Night light on by its own schedule.
    pub schedule: bool,
    pub kelvin: i32,
    /// Field 70 (0x46): live preview flag (`previewColorTemperatureChanges`) set while moving the slider in Windows Settings.
    pub preview: bool,
    pub stamp: u64,
}

fn expect_type(f: bond::Field, typ: u8, what: &str) -> Result<bond::Field, String> {
    if f.typ == typ {
        Ok(f)
    } else {
        Err(format!("field {} ({what}) has type {}, expected {typ}", f.id, f.typ))
    }
}

pub fn decode_state(b: &[u8]) -> Result<StateInfo, String> {
    let blob = parse(b)?;
    let on = match blob.field(0) {
        Some(f) => expect_type(f, bond::INT32, "on").map(|_| true)?,
        None => false,
    };
    let filetime = match blob.field(20) {
        Some(f) => Some(bond::varint(blob.inner, expect_type(f, bond::UINT64, "time of change")?.value)?.0),
        None => None,
    };
    Ok(StateInfo { on, stamp: blob.stamp, filetime })
}

pub fn decode_settings(b: &[u8]) -> Result<SettingsInfo, String> {
    let blob = parse(b)?;
    let schedule = match blob.field(0) {
        Some(f) => blob.inner[expect_type(f, bond::BOOL, "schedule")?.value] != 0,
        None => false,
    };
    let f = expect_type(blob.field_once(40)?.ok_or("field 40 (strength) is missing")?, bond::INT16, "strength")?;
    let k = bond::zigzag_decode(bond::varint(blob.inner, f.value)?.0);
    if !(0..=100_000).contains(&k) {
        return Err(format!("temperature {k} K is out of range"));
    }
    let preview = match blob.field_once(70)? {
        Some(f) => blob.inner[expect_type(f, bond::BOOL, "preview")?.value] != 0,
        None => false,
    };
    Ok(SettingsInfo { schedule, kelvin: k as i32, preview, stamp: blob.stamp })
}

/// State `on` (None = keep), a new stamp and FILETIME (field 20, only when it is there); all other fields byte for byte.
/// On = field 0 INT32 `10 00` right after the header, off = no field 0.
fn state_with(b: &[u8], on: Option<bool>, now_unix: u64, now_filetime: u64) -> Result<Vec<u8>, String> {
    decode_state(b)?;
    let blob = parse(b)?;
    let h = INNER_HEADER.len();
    let mut inner = match (on, blob.field(0)) {
        (Some(true), None) => [&blob.inner[..h], &[0x10, 0x00], &blob.inner[h..]].concat(),
        (Some(false), Some(f)) => [&blob.inner[..f.start], &blob.inner[f.end..]].concat(),
        _ => blob.inner.to_vec(),
    };
    let (fields, _) = bond::fields(&inner, INNER_HEADER.len(), 0)?;
    if let Some(f) = fields.iter().copied().find(|f| f.id == 20) {
        inner = with_value(&inner, f, &bond::varint_bytes(now_filetime));
    }
    Ok(build(next_stamp(blob.stamp, now_unix)?, &inner, blob.rest))
}

/// Night light on or off. Already in that state: the same bytes back (nothing to write).
pub fn encode_state_on(b: &[u8], on: bool, now_unix: u64, now_filetime: u64) -> Result<Vec<u8>, String> {
    if decode_state(b)?.on == on {
        return Ok(b.to_vec());
    }
    state_with(b, Some(on), now_unix, now_filetime)
}

/// Strength 0 to 100 % into field 40 of the settings, and live preview (field 70, `c2 46 01` when true, omitted when false).
/// Nothing else changes; when both match already, the same bytes come back.
pub fn encode_strength_with_preview(b: &[u8], strength: u8, preview: bool, now_unix: u64) -> Result<Vec<u8>, String> {
    let info = decode_settings(b)?;
    let blob = parse(b)?;
    let k = k_from_strength(strength);
    if info.kelvin == k && info.preview == preview {
        return Ok(b.to_vec());
    }
    let mut inner = if info.kelvin != k {
        let f = blob.field(40).ok_or("field 40 (strength) is missing")?;
        with_value(blob.inner, f, &bond::varint_bytes(bond::zigzag_encode(k as i64)))
    } else {
        blob.inner.to_vec()
    };
    let (fields, _) = bond::fields(&inner, INNER_HEADER.len(), 0)?;
    match (preview, fields.iter().copied().find(|f| f.id == 70)) {
        (true, Some(f)) => {
            inner = with_value(&inner, f, &[0x01]);
        }
        (true, None) => {
            // Keep fields in ascending Bond field id order: before the first field above 70, or right after the last below 70.
            let pos = fields
                .iter()
                .find(|f| f.id > 70)
                .map(|f| f.start)
                .or_else(|| fields.iter().rev().find(|f| f.id < 70).map(|f| f.end))
                .unwrap_or(INNER_HEADER.len());
            inner = [&inner[..pos], &[0xC2, 0x46, 0x01], &inner[pos..]].concat();
        }
        (false, Some(f)) => {
            inner = [&inner[..f.start], &inner[f.end..]].concat();
        }
        (false, None) => {}
    }
    let out = build(next_stamp(blob.stamp, now_unix)?, &inner, blob.rest);
    // the result must say exactly what was asked, or nothing is written
    let check = decode_settings(&out)?;
    if check.kelvin != k || check.preview != preview {
        return Err(format!("the new value does not decode to {k} K, preview {preview}"));
    }
    Ok(out)
}

/// Only the live preview flag (field 70) removed; field 40 and everything else byte for byte. No flag: the same bytes back.
pub fn encode_preview_off(b: &[u8], now_unix: u64) -> Result<Vec<u8>, String> {
    if !decode_settings(b)?.preview {
        return Ok(b.to_vec());
    }
    let blob = parse(b)?;
    let f = blob.field_once(70)?.ok_or("field 70 (preview) is missing")?;
    let inner = [&blob.inner[..f.start], &blob.inner[f.end..]].concat();
    let out = build(next_stamp(blob.stamp, now_unix)?, &inner, blob.rest);
    if decode_settings(&out)?.preview {
        return Err("the preview flag is still set".into());
    }
    Ok(out)
}

/// Strength 0 to 100 % into field 40 of the settings with preview off (nothing else changes). The same strength and preview off: the same bytes back.
pub fn encode_strength(b: &[u8], strength: u8, now_unix: u64) -> Result<Vec<u8>, String> {
    encode_strength_with_preview(b, strength, false, now_unix)
}

// --- Registry ---

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    State,
    Settings,
}

impl Key {
    pub fn path(self) -> &'static str {
        match self {
            Key::State => STATE_KEY,
            Key::Settings => SETTINGS_KEY,
        }
    }
    fn name(self) -> &'static str {
        match self {
            Key::State => "state",
            Key::Settings => "settings",
        }
    }
}

/// Win32 error code of a registry call (2 = the key or value does not exist).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RegError(pub i32);

pub trait Registry {
    fn read(&self, key: Key) -> Result<Vec<u8>, RegError>;
    fn write(&mut self, key: Key, data: &[u8]) -> Result<(), RegError>;
}

/// The real registry (HKCU), value "Data". Opens existing keys only, never creates one.
pub struct WinRegistry;

const ERROR_FILE_NOT_FOUND: i32 = 2;
const ERROR_INVALID_DATA: i32 = 13;

struct OpenKey(HKEY);
impl OpenKey {
    fn open(path: &str, access: u32) -> Result<OpenKey, RegError> {
        let mut k: HKEY = 0;
        match unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, ws(path).as_ptr(), 0, access, &mut k) } {
            0 => Ok(OpenKey(k)),
            e => Err(RegError(e)),
        }
    }
}
impl Drop for OpenKey {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}

impl Registry for WinRegistry {
    fn read(&self, key: Key) -> Result<Vec<u8>, RegError> {
        let k = OpenKey::open(key.path(), KEY_READ)?;
        let name = ws(VALUE);
        let (mut n, mut typ) = (0u32, 0u32);
        let r = unsafe { RegQueryValueExW(k.0, name.as_ptr(), std::ptr::null_mut(), &mut typ, std::ptr::null_mut(), &mut n) };
        if r != 0 {
            return Err(RegError(r));
        }
        if typ != REG_BINARY || n > 65_536 {
            return Err(RegError(ERROR_INVALID_DATA));
        }
        let mut b = vec![0u8; n as usize];
        let r = unsafe { RegQueryValueExW(k.0, name.as_ptr(), std::ptr::null_mut(), &mut typ, b.as_mut_ptr(), &mut n) };
        if r != 0 {
            return Err(RegError(r));
        }
        b.truncate(n as usize);
        Ok(b)
    }

    fn write(&mut self, key: Key, data: &[u8]) -> Result<(), RegError> {
        let k = OpenKey::open(key.path(), KEY_SET_VALUE)?;
        match unsafe { RegSetValueExW(k.0, ws(VALUE).as_ptr(), 0, REG_BINARY, data.as_ptr(), data.len() as u32) } {
            0 => Ok(()),
            e => Err(RegError(e)),
        }
    }
}

/// Contents of a FakeRegistry (shared, so that a test can change it between calls).
#[derive(Clone, Debug, Default)]
pub struct FakeData {
    /// None = the key does not exist.
    pub state: Option<Vec<u8>>,
    pub settings: Option<Vec<u8>>,
    /// Number of successful writes.
    pub writes: usize,
    /// Writes to this key fail (access denied), nothing changes.
    pub fail_write: Option<Key>,
    /// After a write the value reads back different (another program wrote right after).
    pub alter_after_write: bool,
}

/// Registry in memory for tests, `--demo` and `--snapshot`: never the real registry.
#[derive(Clone, Default)]
pub struct FakeRegistry(pub Rc<RefCell<FakeData>>);

impl FakeRegistry {
    pub fn new(state: Option<Vec<u8>>, settings: Option<Vec<u8>>) -> FakeRegistry {
        FakeRegistry(Rc::new(RefCell::new(FakeData { state, settings, ..Default::default() })))
    }

    /// The demo: the samples of this PC, on or off, strength `strength`.
    pub fn demo(on: bool, strength: u8) -> FakeRegistry {
        let state = encode_state_on(&samples::STATE_ON, on, samples::STAMP, samples::FILETIME).unwrap_or_default();
        let settings = encode_strength(&samples::SETTINGS_1200, strength, samples::STAMP).unwrap_or_default();
        FakeRegistry::new(Some(state), Some(settings))
    }
}

impl Registry for FakeRegistry {
    fn read(&self, key: Key) -> Result<Vec<u8>, RegError> {
        let d = self.0.borrow();
        let v = match key {
            Key::State => &d.state,
            Key::Settings => &d.settings,
        };
        v.clone().ok_or(RegError(ERROR_FILE_NOT_FOUND))
    }

    fn write(&mut self, key: Key, data: &[u8]) -> Result<(), RegError> {
        let mut d = self.0.borrow_mut();
        if d.fail_write == Some(key) {
            return Err(RegError(5));
        }
        let mut data = data.to_vec();
        if d.alter_after_write {
            if let Some(x) = data.last_mut() {
                *x ^= 1;
            }
        }
        let v = match key {
            Key::State => &mut d.state,
            Key::Settings => &mut d.settings,
        };
        if v.is_none() {
            return Err(RegError(ERROR_FILE_NOT_FOUND)); // keys are never created
        }
        *v = Some(data);
        d.writes += 1;
        Ok(())
    }
}

/// Samples of this PC (Windows 11 build 26300, 9. 12. 2026), for tests and the demo.
pub mod samples {
    pub const STATE_ON: [u8; 43] = [
        0x43, 0x42, 0x01, 0x00, 0x0a, 0x02, 0x01, 0x00, 0x2a, 0x06, 0xac, 0xd2, 0xe2, 0xd8, 0x06, 0x2a, 0x2b, 0x0e, 0x15, 0x43, 0x42, 0x01, 0x00, 0x10, 0x00,
        0xd0, 0x0a, 0x02, 0xc6, 0x14, 0x9a, 0xbc, 0xef, 0xe8, 0x91, 0xef, 0xe1, 0xee, 0x01, 0x00, 0x00, 0x00, 0x00,
    ];
    pub const SETTINGS_1200: [u8; 55] = [
        0x43, 0x42, 0x01, 0x00, 0x0a, 0x02, 0x01, 0x00, 0x2a, 0x06, 0xf2, 0xd2, 0xe2, 0xd8, 0x06, 0x2a, 0x2b, 0x0e, 0x21, 0x43, 0x42, 0x01, 0x00, 0xca, 0x14,
        0x0e, 0x16, 0x00, 0xca, 0x1e, 0x0e, 0x07, 0x00, 0xcf, 0x28, 0xe0, 0x12, 0xca, 0x32, 0x0e, 0x14, 0x2e, 0x16, 0x00, 0xca, 0x3c, 0x0e, 0x05, 0x2e, 0x0e,
        0x00, 0x00, 0x00, 0x00, 0x00,
    ];
    /// A fixed stamp and FILETIME for the demo (9. 12. 2026), so that snapshots never depend on the clock.
    pub const STAMP: u64 = 1_796_799_000;
    pub const FILETIME: u64 = 134_098_000_000_000_000;
}

// --- Control ---

/// What the panel shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NightStatus {
    pub on: bool,
    pub strength: u8,
    pub kelvin: i32,
    /// Windows turns Night light on by its own schedule.
    pub schedule: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NightError {
    /// The key or the value does not exist (Night light never set on this PC, or another Windows version).
    Missing(Key),
    Registry(Key, &'static str, i32),
    /// The value has another shape than dimlark knows: nothing was written.
    Shape(Key, String),
    /// Read back after a write, the value differs from what was written.
    Mismatch(Key),
    /// The live preview flag (field 70) was turned on to apply the strength, and clearing it afterwards failed.
    PreviewNotCleared(Box<NightError>),
}

impl NightError {
    /// Text for the log.
    pub fn text(&self) -> String {
        match self {
            NightError::Missing(k) => {
                format!("Windows Night light {}: the registry value does not exist (turn Night light on once in the Windows settings)", k.name())
            }
            NightError::Registry(k, op, e) => format!("Windows Night light {}: registry {op} failed (error {e})", k.name()),
            NightError::Shape(k, t) => format!("Windows Night light {}: unknown format, nothing written ({t})", k.name()),
            NightError::Mismatch(k) => format!("Windows Night light {}: read back after the write, the value differs", k.name()),
            NightError::PreviewNotCleared(e) => {
                format!("{}; the live preview flag could not be cleared, move the slider again or check the Windows settings", e.text())
            }
        }
    }
}

fn reg_error(key: Key, op: &'static str, e: RegError) -> NightError {
    if e.0 == ERROR_FILE_NOT_FOUND || e.0 == 3 {
        NightError::Missing(key)
    } else {
        NightError::Registry(key, op, e.0)
    }
}

/// Pause between turning the live preview flag (field 70) on and clearing it during a single-shot strength change,
/// so Windows does not coalesce the two registry change notifications into one.
pub const PREVIEW_PULSE_MS: u64 = 150;

/// Clock: (unix seconds, FILETIME).
pub type Clock = Box<dyn Fn() -> (u64, u64)>;
/// Pause in milliseconds (real sleep in normal/CLI mode, no-op or recorder in tests).
pub type Pause = Box<dyn Fn(u64)>;

pub fn system_clock() -> (u64, u64) {
    let d = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    // FILETIME: 100 ns intervals since 1. 1. 1601
    (d.as_secs(), d.as_secs() * 10_000_000 + d.subsec_nanos() as u64 / 100 + 116_444_736_000_000_000)
}

pub fn thread_pause(ms: u64) {
    if ms > 0 {
        std::thread::sleep(std::time::Duration::from_millis(ms));
    }
}

/// Windows Night light over a registry: every operation reads the current value right before it writes (never from memory),
/// writes, and reads it back.
pub struct NightLight {
    reg: Box<dyn Registry>,
    clock: Clock,
    pause: Pause,
    /// Last seen stamp of the settings value, used only as a hint for throttling slider writes.
    last_settings_stamp: Cell<u64>,
}

impl NightLight {
    pub fn new(reg: Box<dyn Registry>) -> NightLight {
        NightLight { reg, clock: Box::new(system_clock), pause: Box::new(thread_pause), last_settings_stamp: Cell::new(0) }
    }

    pub fn with_clock(reg: Box<dyn Registry>, clock: Clock) -> NightLight {
        NightLight { reg, clock, pause: Box::new(|_| {}), last_settings_stamp: Cell::new(0) }
    }

    pub fn with_clock_and_pause(reg: Box<dyn Registry>, clock: Clock, pause: Pause) -> NightLight {
        NightLight { reg, clock, pause, last_settings_stamp: Cell::new(0) }
    }

    /// How many seconds the last written/read settings stamp is ahead of the clock (0 when at or behind it).
    pub fn stamp_ahead_s(&self) -> u64 {
        let (now, _) = (self.clock)();
        self.last_settings_stamp.get().saturating_sub(now)
    }

    fn read(&self, key: Key) -> Result<Vec<u8>, NightError> {
        self.reg.read(key).map_err(|e| reg_error(key, "read", e))
    }

    fn write_checked(&mut self, key: Key, data: &[u8]) -> Result<(), NightError> {
        self.reg.write(key, data).map_err(|e| reg_error(key, "write", e))?;
        if self.read(key)? != data {
            return Err(NightError::Mismatch(key));
        }
        if key == Key::Settings {
            if let Ok(b) = parse(data) {
                self.last_settings_stamp.set(b.stamp);
            }
        }
        Ok(())
    }

    fn state(&self) -> Result<(Vec<u8>, StateInfo), NightError> {
        let b = self.read(Key::State)?;
        let s = decode_state(&b).map_err(|t| NightError::Shape(Key::State, t))?;
        Ok((b, s))
    }

    fn settings(&self) -> Result<(Vec<u8>, SettingsInfo), NightError> {
        let b = self.read(Key::Settings)?;
        let s = decode_settings(&b).map_err(|t| NightError::Shape(Key::Settings, t))?;
        self.last_settings_stamp.set(s.stamp);
        Ok((b, s))
    }

    pub fn status(&self) -> Result<NightStatus, NightError> {
        let (_, st) = self.state()?;
        let (_, se) = self.settings()?;
        Ok(NightStatus { on: st.on, strength: strength_from_k(se.kelvin), kelvin: se.kelvin, schedule: se.schedule })
    }

    pub fn set_on(&mut self, on: bool) -> Result<NightStatus, NightError> {
        // both values must have the known shape before anything is written
        let (b, _) = self.state()?;
        let (se_b, se) = self.settings()?;
        let (now, ft) = (self.clock)();
        // clear a lingering preview flag (field 70) so switching on or off never leaves a preview stuck
        if se.preview {
            let cleared = encode_preview_off(&se_b, now).map_err(|t| NightError::Shape(Key::Settings, t))?;
            self.write_checked(Key::Settings, &cleared)?;
        }
        let new = encode_state_on(&b, on, now, ft).map_err(|t| NightError::Shape(Key::State, t))?;
        if new != b {
            self.write_checked(Key::State, &new)?;
        }
        self.status()
    }

    /// The opposite of what the registry says right now.
    pub fn toggle(&mut self) -> Result<NightStatus, NightError> {
        let (_, s) = self.state()?;
        self.set_on(!s.on)
    }

    /// Sets the strength in one shot (CLI `--night-light 0-100` or exit flush).
    /// When Night light is on, Windows applies a new strength from the settings key when field 70
    /// (`previewColorTemperatureChanges`) is set, so we write with preview on, pause briefly, and clear preview.
    pub fn set_strength(&mut self, strength: u8) -> Result<NightStatus, NightError> {
        let (old, se) = self.settings()?;
        let (_, st) = self.state()?;
        let k = k_from_strength(strength);
        if !st.on {
            let (now, _) = (self.clock)();
            let new = encode_strength_with_preview(&old, strength, false, now).map_err(|t| NightError::Shape(Key::Settings, t))?;
            if new != old {
                self.write_checked(Key::Settings, &new)?;
            }
            return self.status();
        }
        if se.kelvin == k && !se.preview {
            return self.status();
        }
        let (now1, _) = (self.clock)();
        let with_preview = encode_strength_with_preview(&old, strength, true, now1).map_err(|t| NightError::Shape(Key::Settings, t))?;
        if with_preview != old {
            if let Err(e) = self.write_checked(Key::Settings, &with_preview) {
                // the write may have gone through (a different read back): never leave field 70 behind silently
                return Err(match self.clear_preview() {
                    Ok(_) => e,
                    Err(_) => NightError::PreviewNotCleared(Box::new(e)),
                });
            }
        }
        (self.pause)(PREVIEW_PULSE_MS);
        self.clear_preview()
    }

    /// Slider drag write: when Night light is on, sets field 70 (live preview) so Windows updates the screen right away;
    /// when Night light is off, writes only field 40 without turning preview on. Returns `(status, preview_active)`.
    pub fn set_strength_preview(&mut self, strength: u8) -> Result<(NightStatus, bool), NightError> {
        let (old, _) = self.settings()?;
        let (_, st) = self.state()?;
        let want_preview = st.on;
        let (now, _) = (self.clock)();
        let new = encode_strength_with_preview(&old, strength, want_preview, now).map_err(|t| NightError::Shape(Key::Settings, t))?;
        if new != old {
            self.write_checked(Key::Settings, &new)?;
        }
        Ok((self.status()?, want_preview))
    }

    /// Stores the strength (field 40) with the preview flag off and no pulse: used right before a switch, which applies it.
    pub fn store_strength(&mut self, strength: u8) -> Result<NightStatus, NightError> {
        let (old, _) = self.settings()?;
        let (now, _) = (self.clock)();
        let new = encode_strength_with_preview(&old, strength, false, now).map_err(|t| NightError::Shape(Key::Settings, t))?;
        if new != old {
            self.write_checked(Key::Settings, &new)?;
        }
        self.status()
    }

    /// Whether the registry holds the live preview flag right now (read only).
    pub fn preview_set(&self) -> Result<bool, NightError> {
        Ok(self.settings()?.1.preview)
    }

    /// Clears field 70 (live preview); field 40 (the temperature) stays byte for byte.
    pub fn clear_preview(&mut self) -> Result<NightStatus, NightError> {
        let (cur, se) = self.settings()?;
        if !se.preview {
            return self.status();
        }
        let (now, _) = (self.clock)();
        let off = encode_preview_off(&cur, now).map_err(|t| NightError::Shape(Key::Settings, t))?;
        if let Err(e) = self.write_checked(Key::Settings, &off) {
            return Err(NightError::PreviewNotCleared(Box::new(e)));
        }
        self.status()
    }
}

/// `--night-light-status`: the decoded values (reads only, writes nothing).
pub fn status_lines(reg: &dyn Registry) -> (Vec<String>, bool) {
    let mut out = Vec::new();
    let mut ok = true;
    let time = |s: u64| crate::logic::time_text(((s % 86_400) / 60) as i32);
    match reg.read(Key::State).map_err(|e| reg_error(Key::State, "read", e)).and_then(|b| decode_state(&b).map_err(|t| NightError::Shape(Key::State, t))) {
        Ok(s) => out.push(format!(
            "state: {} (stamp {} = {} UTC, change time {})",
            if s.on { "on" } else { "off" },
            s.stamp,
            time(s.stamp),
            s.filetime.map(|f| f.to_string()).unwrap_or_else(|| "missing".into())
        )),
        Err(e) => {
            ok = false;
            out.push(format!("error: {}", e.text()));
        }
    }
    match reg
        .read(Key::Settings)
        .map_err(|e| reg_error(Key::Settings, "read", e))
        .and_then(|b| decode_settings(&b).map_err(|t| NightError::Shape(Key::Settings, t)))
    {
        Ok(s) => out.push(format!(
            "settings: strength {} % ({} K), schedule in Windows {}{} (stamp {} = {} UTC)",
            strength_from_k(s.kelvin),
            s.kelvin,
            if s.schedule { "on" } else { "off" },
            if s.preview { ", preview on" } else { "" },
            s.stamp,
            time(s.stamp)
        )),
        Err(e) => {
            ok = false;
            out.push(format!("error: {}", e.text()));
        }
    }
    (out, ok)
}

// --- Watching: a thread per key, a message to the window after every change ---

/// Watches both keys (RegNotifyChangeKeyValue, synchronous, in its own thread) and posts `msg` to `window` after every
/// change: wParam 0. When a key cannot be opened or watched, the thread ends and posts wParam 1 + 2 x key index and
/// lParam = error code (the window writes it to the log).
pub fn watch(window: HWND, msg: u32) {
    for (i, key) in [Key::State, Key::Settings].into_iter().enumerate() {
        let path = key.path();
        let spawned = std::thread::Builder::new().name(format!("night light {}", key.name())).stack_size(64 * 1024).spawn(move || {
            let k = match OpenKey::open(path, KEY_NOTIFY) {
                Ok(k) => k,
                Err(e) => {
                    unsafe { PostMessageW(window, msg, 1 + 2 * i, e.0 as isize) };
                    return;
                }
            };
            loop {
                let r = unsafe { RegNotifyChangeKeyValue(k.0, 0, REG_NOTIFY_CHANGE_LAST_SET, 0, 0) };
                if r != 0 {
                    unsafe { PostMessageW(window, msg, 1 + 2 * i, r as isize) };
                    return;
                }
                unsafe { PostMessageW(window, msg, 0, 0) };
            }
        });
        if spawned.is_err() {
            unsafe { PostMessageW(window, msg, 1 + 2 * i, -1) };
        }
    }
}

/// Text for the log of a watch message (wParam, lParam from `watch`).
pub fn watch_error_text(wp: usize, lp: isize) -> String {
    let key = if (wp - 1) / 2 == 0 { Key::State } else { Key::Settings };
    format!("Windows Night light {}: changes are not watched (error {lp}), the panel shows the state read on open", key.name())
}

// --- Win32: function from a library, and the linear colour ramp of --reset-colors ---

#[link(name = "kernel32")]
extern "system" {
    fn LoadLibraryW(name: *const u16) -> isize;
    fn GetProcAddress(m: isize, name: *const u8) -> *const c_void;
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

#[link(name = "gdi32")]
extern "system" {
    fn CreateDCW(driver: *const u16, device: *const u16, output: *const u16, init: *const c_void) -> HDC;
    fn SetDeviceGammaRamp(dc: HDC, ramp: *const c_void) -> BOOL;
    fn GetDeviceGammaRamp(dc: HDC, ramp: *mut c_void) -> BOOL;
}

/// Colour ramp: 3 x 256 WORD (red, green, blue).
type Ramp = [[u16; 256]; 3];

fn linear_ramp() -> Ramp {
    let mut r = [[0u16; 256]; 3];
    for c in r.iter_mut() {
        for (i, v) in c.iter_mut().enumerate() {
            *v = (i * 257) as u16;
        }
    }
    r
}

unsafe extern "system" fn collect(h: HMONITOR, _dc: HDC, _r: *mut RECT, lp: LPARAM) -> BOOL {
    (*(lp as *mut Vec<isize>)).push(h);
    1
}

/// Devices (\\.\DISPLAYn) of all monitors.
fn devices() -> Vec<String> {
    let mut hm: Vec<isize> = Vec::new();
    unsafe { EnumDisplayMonitors(0, std::ptr::null(), Some(collect), &mut hm as *mut Vec<isize> as LPARAM) };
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

/// --reset-colors: a linear colour ramp on all monitors, checked by reading it back.
pub fn restore_everywhere() -> Vec<String> {
    let z = devices();
    if z.is_empty() {
        return vec!["no monitor".into()];
    }
    let linear = linear_ramp();
    z.iter()
        .map(|d| {
            let name = d.trim_start_matches(r"\\.\");
            let dc = unsafe { CreateDCW(ws("DISPLAY").as_ptr(), ws(d).as_ptr(), std::ptr::null(), std::ptr::null()) };
            if dc == 0 {
                return format!("{name}: the monitor cannot be opened");
            }
            let set = unsafe { SetDeviceGammaRamp(dc, linear.as_ptr() as *const c_void) } != 0;
            let mut back: Ramp = [[0; 256]; 3];
            let read = unsafe { GetDeviceGammaRamp(dc, back.as_mut_ptr() as *mut c_void) } != 0;
            unsafe { DeleteDC(dc) };
            let same = read && back.iter().zip(&linear).all(|(a, b)| a.iter().zip(b).all(|(&p, &q)| (p as i32 - q as i32).abs() <= 256));
            match (set, same) {
                (true, true) => format!("{name}: back to normal (linear ramp, checked by reading)"),
                (true, false) => format!("{name}: written, but the ramp read back is not linear"),
                _ => format!("{name}: Windows refused the linear ramp"),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(t: &str) -> Vec<u8> {
        t.split_whitespace().map(|x| u8::from_str_radix(x, 16).unwrap()).collect()
    }

    const ON: &str = "43 42 01 00 0a 02 01 00 2a 06 ac d2 e2 d8 06 2a 2b 0e 15 43 42 01 00 10 00 d0 0a 02 c6 14 9a bc ef e8 91 ef e1 ee 01 00 00 00 00";
    const OFF: &str = "43 42 01 00 0a 02 01 00 2a 06 90 d7 e2 d8 06 2a 2b 0e 13 43 42 01 00 d0 0a 02 c6 14 9a bc ef e8 91 ef e1 ee 01 00 00 00 00";
    const SET_1200: &str =
        "43 42 01 00 0a 02 01 00 2a 06 f2 d2 e2 d8 06 2a 2b 0e 21 43 42 01 00 ca 14 0e 16 00 ca 1e 0e 07 00 cf 28 e0 12 ca 32 0e 14 2e 16 00 ca 3c 0e 05 2e 0e 00 00 00 00 00";
    const STATE_PER_DEVICE: &str =
        "43 42 01 00 0a 02 01 00 2a 06 8c cb e6 d6 06 2a 2b 0e 16 43 42 01 00 10 00 d0 0a 02 c6 14 e6 e4 e5 86 eb 87 d8 ee 01 01 00 00 00 00";
    const SET_5069: &str =
        "43 42 01 00 0a 02 01 00 2a 06 8a cb e6 d6 06 2a 2b 0e 22 43 42 01 00 ca 14 0e 16 00 ca 1e 0e 07 00 cf 28 9a 4f ca 32 0e 14 2e 16 00 ca 3c 0e 05 2e 0e 00 01 00 00 00 00";

    /// The inside of a blob (without the wrapper), for comparing everything except the stamp.
    fn inner(b: &[u8]) -> Vec<u8> {
        parse(b).unwrap().inner.to_vec()
    }

    /// The inside with field 20 (FILETIME) blanked, for comparing everything except the time of change.
    fn inner_without_filetime(b: &[u8]) -> Vec<u8> {
        let blob = parse(b).unwrap();
        let f = blob.field(20).unwrap();
        with_value(blob.inner, f, &[0])
    }

    fn stamp(b: &[u8]) -> u64 {
        parse(b).unwrap().stamp
    }

    #[test]
    fn samples_of_this_pc_decode() {
        let on = decode_state(&hex(ON)).unwrap();
        assert!(on.on);
        assert_eq!(on.stamp, 1_796_778_284);
        assert!(on.filetime.is_some());
        let off = decode_state(&hex(OFF)).unwrap();
        assert!(!off.on);
        assert_eq!(off.filetime, on.filetime);
        let s = decode_settings(&hex(SET_1200)).unwrap();
        assert_eq!((s.kelvin, strength_from_k(s.kelvin), s.schedule, s.preview), (1200, 100, false, false));
        // per-device values: STOP_BASE (01) before the end and a 3 byte rest
        let pd = decode_state(&hex(STATE_PER_DEVICE)).unwrap();
        assert!(pd.on);
        let s = decode_settings(&hex(SET_5069)).unwrap();
        assert_eq!((s.kelvin, strength_from_k(s.kelvin), s.schedule, s.preview), (5069, 27, false, false));
        // the constants of the demo are the same samples
        assert_eq!(samples::STATE_ON.to_vec(), hex(ON));
        assert_eq!(samples::SETTINGS_1200.to_vec(), hex(SET_1200));
        // schedule on: field 0 BOOL 1 in front
        let mut b = parse(&hex(SET_1200)).unwrap().inner.to_vec();
        b.splice(4..4, [0x02, 0x01]);
        let with_schedule = build(5, &b, &[0, 0, 0, 0]);
        assert!(decode_settings(&with_schedule).unwrap().schedule);
    }

    #[test]
    fn no_change_gives_the_same_bytes() {
        for t in [ON, OFF, SET_1200, STATE_PER_DEVICE, SET_5069] {
            let b = hex(t);
            let p = parse(&b).unwrap();
            assert_eq!(build(p.stamp, p.inner, p.rest), b, "{t}");
        }
        assert_eq!(encode_state_on(&hex(ON), true, 2_000_000_000, 1).unwrap(), hex(ON));
        assert_eq!(encode_state_on(&hex(OFF), false, 2_000_000_000, 1).unwrap(), hex(OFF));
        assert_eq!(encode_strength(&hex(SET_1200), 100, 2_000_000_000).unwrap(), hex(SET_1200));
        assert_eq!(encode_strength(&hex(SET_5069), 27, 2_000_000_000).unwrap(), hex(SET_5069), "5069 K stays, 27 % would be 5069 K");
    }

    #[test]
    fn on_and_off_give_the_samples() {
        let ft = decode_state(&hex(ON)).unwrap().filetime.unwrap();
        let now = 1_796_779_000;
        let on = encode_state_on(&hex(OFF), true, now, ft).unwrap();
        assert_eq!(inner(&on), inner(&hex(ON)), "the inside of the sample that was on");
        assert_eq!(stamp(&on), now);
        let off = encode_state_on(&hex(ON), false, now, ft).unwrap();
        assert_eq!(inner(&off), inner(&hex(OFF)));
        // with another FILETIME everything else stays byte for byte, N is recalculated
        let on2 = encode_state_on(&hex(OFF), true, now, 5).unwrap();
        assert_eq!(decode_state(&on2).unwrap().filetime, Some(5));
        assert_eq!(inner_without_filetime(&on2), inner_without_filetime(&hex(ON)));
        assert_eq!(on2[18] as usize, inner(&on2).len());
        assert_eq!(parse(&on2).unwrap().rest, &[0, 0, 0], "the real blob ends with 3 zero bytes after the inside");
        // per-device: the rest of 3 bytes and STOP_BASE stay
        let pd = encode_state_on(&hex(STATE_PER_DEVICE), false, now, 7).unwrap();
        assert!(!decode_state(&pd).unwrap().on);
        assert_eq!(parse(&pd).unwrap().rest, &[0, 0, 0]);
        assert!(inner(&pd).ends_with(&[0x01, 0x00]));
    }

    #[test]
    fn strength_to_kelvin_and_bytes() {
        assert_eq!((k_from_strength(50), k_from_strength(0), k_from_strength(100), k_from_strength(200)), (3850, 6500, 1200, 1200));
        assert_eq!((strength_from_k(3850), strength_from_k(6500), strength_from_k(1200), strength_from_k(9000), strength_from_k(0)), (50, 0, 100, 0, 100));
        let now = 1_796_779_000;
        let b = encode_strength(&hex(SET_1200), 50, now).unwrap();
        let i = inner(&b);
        assert!(i.windows(4).any(|w| w == [0xcf, 0x28, 0x94, 0x3c]), "varint(7700)");
        assert_eq!(decode_settings(&b).unwrap(), SettingsInfo { schedule: false, kelvin: 3850, preview: false, stamp: now });
        assert_eq!(b[18] as usize, i.len());
        // only field 40 changed
        let old = inner(&hex(SET_1200));
        let p = old.windows(2).position(|w| w == [0xcf, 0x28]).unwrap();
        assert_eq!(&i[..p + 2], &old[..p + 2]);
        assert_eq!(&i[p + 4..], &old[p + 4..]);
        for (s, k) in [(0u8, 6500), (100, 1200), (27, 5069)] {
            let b = encode_strength(&hex(SET_5069), s, now).unwrap();
            assert_eq!(decode_settings(&b).unwrap().kelvin, k);
            assert_eq!(b[18] as usize, inner(&b).len(), "N recalculated");
            assert_eq!(parse(&b).unwrap().rest, &[0, 0, 0]);
        }
        // 0 % = 6500 K = 13000 = c8 65
        assert!(inner(&encode_strength(&hex(SET_1200), 0, now).unwrap()).windows(4).any(|w| w == [0xcf, 0x28, 0xc8, 0x65]));
    }

    #[test]
    fn preview_field_70_round_trips_and_keeps_order() {
        let now = 1_796_779_000;
        let orig = hex(SET_1200);
        // turning preview on inserts c2 46 01 right before STOP (00) and grows N by 3
        let with_p = encode_strength_with_preview(&orig, 50, true, now).unwrap();
        let i = inner(&with_p);
        assert!(i.ends_with(&[0xc2, 0x46, 0x01, 0x00]), "field 70 BOOL 1 before STOP: {i:02x?}");
        assert_eq!(with_p[18] as usize, i.len());
        assert_eq!(i.len(), inner(&orig).len() + 3);
        assert_eq!(decode_settings(&with_p).unwrap(), SettingsInfo { schedule: false, kelvin: 3850, preview: true, stamp: now });
        // same strength and preview already on: unchanged
        assert_eq!(encode_strength_with_preview(&with_p, 50, true, now + 10).unwrap(), with_p);
        // clearing preview removes field 70 and restores the exact original inside (with 100 % = 1200 K)
        let back = encode_strength_with_preview(&with_p, 100, false, now + 1).unwrap();
        assert_eq!(inner(&back), inner(&orig));
        assert!(!decode_settings(&back).unwrap().preview);
        // per-device sample has STOP_BASE (01) before STOP (00): field 70 goes before STOP_BASE
        let pd_p = encode_strength_with_preview(&hex(SET_5069), 27, true, now).unwrap();
        assert!(inner(&pd_p).ends_with(&[0xc2, 0x46, 0x01, 0x01, 0x00]), "{:02x?}", inner(&pd_p));
        assert!(decode_settings(&pd_p).unwrap().preview);
        // when a field above 70 exists (field 80 darkMode: c2 50 01), field 70 goes before it
        let mut with_80 = inner(&orig);
        let stop = with_80.len() - 1;
        with_80.splice(stop..stop, [0xc2, 0x50, 0x01]);
        let b80 = build(stamp(&orig), &with_80, &[0, 0, 0]);
        let b70_80 = encode_strength_with_preview(&b80, 50, true, now).unwrap();
        let i70_80 = inner(&b70_80);
        assert!(i70_80.ends_with(&[0xc2, 0x46, 0x01, 0xc2, 0x50, 0x01, 0x00]), "{i70_80:02x?}");
        let back_80 = encode_strength_with_preview(&b70_80, 100, false, now + 1).unwrap();
        assert_eq!(inner(&back_80), with_80, "field 80 stays untouched");
        // wrong type for field 70 (INT16 instead of BOOL) is refused
        let mut bad_70 = inner(&orig);
        let stop = bad_70.len() - 1;
        bad_70.splice(stop..stop, [0xcf, 0x46, 0x02]);
        let bad_70 = build(stamp(&orig), &bad_70, &[0, 0, 0]);
        assert!(decode_settings(&bad_70).unwrap_err().contains("70"));
        assert!(encode_strength_with_preview(&bad_70, 50, true, now).is_err());
    }

    #[test]
    fn stamp_is_always_newer() {
        let old = stamp(&hex(ON));
        // the clock is behind the stored stamp: old + 1
        let b = encode_state_on(&hex(ON), false, 1_000, 1).unwrap();
        assert_eq!(stamp(&b), old + 1);
        let b = encode_strength(&hex(SET_1200), 50, 0).unwrap();
        assert_eq!(stamp(&b), stamp(&hex(SET_1200)) + 1);
        // a longer and a shorter varint of the stamp: the wrapper is rebuilt right
        let off = hex(OFF);
        let ft = decode_state(&off).unwrap().filetime.unwrap();
        for now in [1u64 << 40, 300] {
            let p = parse(&off).unwrap();
            let small = build(now, p.inner, p.rest);
            // the same FILETIME length, so the difference is field 0 (2 bytes) and the stamp varint
            let b = encode_state_on(&small, true, 0, ft).unwrap();
            assert_eq!(stamp(&b), now + 1);
            assert!(decode_state(&b).unwrap().on);
            assert_eq!(b.len() as i64 - small.len() as i64, 2 + bond::varint_bytes(now + 1).len() as i64 - bond::varint_bytes(now).len() as i64);
        }
        assert_eq!(next_stamp(10, 20), Ok(20));
        assert_eq!(next_stamp(20, 20), Ok(21));
        // a broken stamp at its maximum never wraps to a smaller one: refused, nothing written
        assert!(next_stamp(u64::MAX, 1_900_000_000).is_err());
        let set = hex(SET_1200);
        let p = parse(&set).unwrap();
        let max = build(u64::MAX, p.inner, p.rest);
        assert!(encode_strength(&max, 50, 1_900_000_000).is_err());
    }

    #[test]
    fn lists_nested_too_deep_are_refused_without_overflow() {
        // field 80 of type LIST, 20 000 levels of a list in a list (0b 01), the last one empty (0b 00)
        let deep = |levels: usize| {
            let mut v = inner(&hex(SET_1200));
            let stop = v.len() - 1;
            let mut add = vec![0xc0 | bond::LIST, 80];
            for _ in 0..levels {
                add.extend_from_slice(&[bond::LIST, 0x01]);
            }
            add.extend_from_slice(&[bond::LIST, 0x00]);
            v.splice(stop..stop, add);
            build(stamp(&hex(SET_1200)), &v, &[0, 0, 0])
        };
        // a small stack like the main thread of the exe: an overflow here would end the test run
        let handle = std::thread::Builder::new()
            .stack_size(1 << 20)
            .spawn(move || {
                let err = decode_settings(&deep(20_000)).unwrap_err();
                assert!(err.contains("too deep"), "{err}");
                assert!(decode_settings(&deep(5_000)).is_err());
                // a few levels are still read
                assert_eq!(decode_settings(&deep(3)).unwrap().kelvin, decode_settings(&hex(SET_1200)).unwrap().kelvin);
            })
            .unwrap();
        handle.join().unwrap();
    }

    #[test]
    fn doubled_field_70_is_refused_and_clearing_keeps_field_40() {
        let now = 1_796_779_000;
        // field 70 twice (c2 46 01 c2 46 01): a change would touch one copy only, so the value is refused
        let mut twice = inner(&hex(SET_1200));
        let stop = twice.len() - 1;
        twice.splice(stop..stop, [0xc2, 0x46, 0x01, 0xc2, 0x46, 0x01]);
        let twice = build(stamp(&hex(SET_1200)), &twice, &[0, 0, 0]);
        assert!(decode_settings(&twice).unwrap_err().contains("70"));
        assert!(encode_preview_off(&twice, now).is_err());
        let reg = FakeRegistry::new(Some(hex(ON)), Some(twice));
        let mut n = NightLight::with_clock(Box::new(reg.clone()), Box::new(move || (now, 42)));
        assert!(matches!(n.clear_preview(), Err(NightError::Shape(Key::Settings, _))));
        assert_eq!(reg.0.borrow().writes, 0);
        // 4000 K is not a whole percent: clearing the preview flag keeps it at 4000 K (no round trip through the percent)
        let set = hex(SET_1200);
        let p = parse(&set).unwrap();
        let f40 = p.field(40).unwrap();
        let k4000 = with_value(p.inner, f40, &bond::varint_bytes(bond::zigzag_encode(4000)));
        let stop = k4000.len() - 1;
        let k4000_p = [&k4000[..stop], &[0xc2, 0x46, 0x01], &k4000[stop..]].concat();
        let b = build(p.stamp, &k4000_p, p.rest);
        assert_eq!(decode_settings(&b).unwrap().kelvin, 4000);
        let off = encode_preview_off(&b, now).unwrap();
        assert_eq!(inner(&off), k4000, "only field 70 removed, field 40 byte for byte");
        let reg = FakeRegistry::new(Some(hex(ON)), Some(b));
        let mut n = NightLight::with_clock(Box::new(reg.clone()), Box::new(move || (now, 42)));
        assert_eq!(n.clear_preview().unwrap().kelvin, 4000);
        let reg = FakeRegistry::new(Some(hex(ON)), Some(build(p.stamp, &k4000_p, p.rest)));
        let mut n = NightLight::with_clock(Box::new(reg.clone()), Box::new(move || (now, 42)));
        assert_eq!(n.toggle().unwrap().kelvin, 4000, "switching clears the flag and keeps 4000 K");
        assert!(!n.preview_set().unwrap());
    }

    #[test]
    fn stored_strength_survives_the_switch() {
        // a strength still waiting for its write is stored before the switch: the switch turns on with it, no preview
        let (reg, mut n) = light(OFF, SET_1200);
        let s = n.store_strength(80).unwrap();
        assert_eq!((s.on, s.strength), (false, 80));
        let s = n.toggle().unwrap();
        assert_eq!((s.on, s.strength), (true, 80));
        assert!(!decode_settings(reg.0.borrow().settings.as_ref().unwrap()).unwrap().preview);
    }

    #[test]
    fn wrong_shapes_are_refused() {
        let on = hex(ON);
        let mut other_prefix = on.clone();
        other_prefix[4] = 0x0b;
        let mut n_too_big = on.clone();
        n_too_big[18] = 0x40;
        let mut unknown_type = on.clone();
        unknown_type[25] = 0xd3; // field 10 with type 19
        let set_1200 = hex(SET_1200);
        let p = parse(&set_1200).unwrap();
        let mut no_40 = p.inner.to_vec();
        let f = p.field(40).unwrap();
        no_40.drain(f.start..f.end);
        let no_40 = build(p.stamp, &no_40, p.rest);
        let mut cut_varint = on[..15].to_vec();
        cut_varint[14] = 0x86; // the stamp varint never ends
        for (name, b) in [
            ("other prefix", other_prefix),
            ("N larger than the value", n_too_big),
            ("unknown type", unknown_type),
            ("empty", Vec::new()),
            ("cut varint", cut_varint),
            ("cut inside", on[..30].to_vec()),
        ] {
            assert!(decode_state(&b).is_err(), "{name}");
            assert!(encode_state_on(&b, false, 1, 1).is_err(), "{name}");
            assert!(encode_state_on(&b, true, 1, 1).is_err(), "{name}");
        }
        assert!(decode_settings(&no_40).unwrap_err().contains("40"));
        assert!(encode_strength(&no_40, 50, 1).is_err());
        assert!(decode_settings(&[]).is_err());
        // nothing is written for a wrong shape
        let reg = FakeRegistry::new(Some(hex(ON)), Some(no_40));
        let mut n = NightLight::with_clock(Box::new(reg.clone()), Box::new(|| (1, 1)));
        assert!(matches!(n.set_strength(50), Err(NightError::Shape(Key::Settings, _))));
        assert!(matches!(n.toggle(), Err(NightError::Shape(Key::Settings, _))), "a wrong settings value stops a toggle too");
        let reg2 = FakeRegistry::new(Some(on[..30].to_vec()), Some(hex(SET_1200)));
        let mut n2 = NightLight::with_clock(Box::new(reg2.clone()), Box::new(|| (1, 1)));
        assert!(matches!(n2.set_on(false), Err(NightError::Shape(Key::State, _))));
        assert!(matches!(n2.set_strength(10), Err(NightError::Shape(Key::State, _))));
        assert_eq!((reg.0.borrow().writes, reg2.0.borrow().writes), (0, 0));
    }

    fn light(state: &str, settings: &str) -> (FakeRegistry, NightLight) {
        let reg = FakeRegistry::new(Some(hex(state)), Some(hex(settings)));
        let n = NightLight::with_clock(Box::new(reg.clone()), Box::new(|| (1_796_779_000, 42)));
        (reg, n)
    }

    #[test]
    fn toggle_reads_the_registry_not_memory() {
        let (reg, mut n) = light(ON, SET_1200);
        assert_eq!(n.status().unwrap(), NightStatus { on: true, strength: 100, kelvin: 1200, schedule: false });
        assert!(!n.toggle().unwrap().on);
        assert_eq!(reg.0.borrow().writes, 1);
        // Windows (or the user in Settings) turns it on again behind dimlark's back: the next toggle turns it off
        reg.0.borrow_mut().state = Some(hex(ON));
        assert!(!n.toggle().unwrap().on);
        assert!(!decode_state(reg.0.borrow().state.as_ref().unwrap()).unwrap().on);
        // set_on to the current state writes nothing
        let w = reg.0.borrow().writes;
        assert!(!n.set_on(false).unwrap().on);
        assert_eq!(reg.0.borrow().writes, w);
        // strength while off: only the settings, no preview
        let s = n.set_strength(50).unwrap();
        assert_eq!((s.on, s.strength, s.kelvin), (false, 50, 3850));
        assert_eq!(reg.0.borrow().writes, w + 1);
        assert!(!decode_settings(reg.0.borrow().settings.as_ref().unwrap()).unwrap().preview);
        // strength while on: settings with preview on, pause, then settings with preview cleared (state is not touched)
        reg.0.borrow_mut().state = Some(hex(ON));
        let pauses = Rc::new(RefCell::new(Vec::<u64>::new()));
        let p_log = pauses.clone();
        let mut n = NightLight::with_clock_and_pause(Box::new(reg.clone()), Box::new(|| (1_796_779_000, 42)), Box::new(move |ms| p_log.borrow_mut().push(ms)));
        let s = n.set_strength(20).unwrap();
        assert_eq!((s.on, s.strength), (true, 20));
        assert_eq!(reg.0.borrow().writes, w + 3, "preview on + preview off");
        assert_eq!(*pauses.borrow(), vec![PREVIEW_PULSE_MS]);
        assert_eq!(reg.0.borrow().state.as_ref().unwrap(), &hex(ON), "state unchanged during strength change");
        assert!(!decode_settings(reg.0.borrow().settings.as_ref().unwrap()).unwrap().preview, "preview cleared at the end");
        // the same strength again writes nothing
        n.set_strength(20).unwrap();
        assert_eq!(reg.0.borrow().writes, w + 3);
        assert_eq!(pauses.borrow().len(), 1);
    }

    #[test]
    fn preview_drag_and_cleanup_on_toggle() {
        let (reg, mut n) = light(ON, SET_1200);
        // drag while on keeps preview on in settings until clear_preview
        let (s, preview_on) = n.set_strength_preview(60).unwrap();
        assert_eq!((s.strength, preview_on), (60, true));
        assert!(decode_settings(reg.0.borrow().settings.as_ref().unwrap()).unwrap().preview);
        let (lines, ok) = status_lines(&reg);
        assert!(ok && lines[1].contains("preview on"), "{lines:?}");
        // clear_preview turns field 70 off and keeps 60 %
        let s = n.clear_preview().unwrap();
        assert_eq!(s.strength, 60);
        assert!(!decode_settings(reg.0.borrow().settings.as_ref().unwrap()).unwrap().preview);
        // a second clear_preview writes nothing
        let w = reg.0.borrow().writes;
        n.clear_preview().unwrap();
        assert_eq!(reg.0.borrow().writes, w);
        // if a lingering preview flag was left in settings, set_on / toggle clears it before switching
        let (_, preview_on) = n.set_strength_preview(40).unwrap();
        assert!(preview_on);
        assert!(decode_settings(reg.0.borrow().settings.as_ref().unwrap()).unwrap().preview);
        let s = n.toggle().unwrap();
        assert!(!s.on);
        assert!(!decode_settings(reg.0.borrow().settings.as_ref().unwrap()).unwrap().preview);
        // drag while off writes strength without preview
        let (s, preview_on) = n.set_strength_preview(30).unwrap();
        assert_eq!((s.strength, preview_on), (30, false));
        assert!(!decode_settings(reg.0.borrow().settings.as_ref().unwrap()).unwrap().preview);
    }

    /// The settings write works once (preview on), then the clear-preview write fails: reported clearly, never silent.
    struct FailSecondSettings {
        state: Vec<u8>,
        settings: Vec<u8>,
        settings_writes: u32,
    }

    impl Registry for FailSecondSettings {
        fn read(&self, key: Key) -> Result<Vec<u8>, RegError> {
            Ok(if key == Key::State { self.state.clone() } else { self.settings.clone() })
        }
        fn write(&mut self, key: Key, data: &[u8]) -> Result<(), RegError> {
            if key == Key::State {
                self.state = data.to_vec();
                return Ok(());
            }
            self.settings_writes += 1;
            if self.settings_writes > 1 {
                return Err(RegError(5));
            }
            self.settings = data.to_vec();
            Ok(())
        }
    }

    #[test]
    fn failed_preview_clear_is_reported() {
        let reg = FailSecondSettings { state: hex(ON), settings: hex(SET_1200), settings_writes: 0 };
        let mut n = NightLight::with_clock(Box::new(reg), Box::new(|| (1_796_779_000, 42)));
        let e = n.set_strength(50).unwrap_err();
        assert_eq!(e, NightError::PreviewNotCleared(Box::new(NightError::Registry(Key::Settings, "write", 5))));
        assert!(e.text().contains("preview flag could not be cleared"));
        // a failed single write changes nothing
        let (reg, mut n) = light(ON, SET_1200);
        reg.0.borrow_mut().fail_write = Some(Key::State);
        assert_eq!(n.toggle(), Err(NightError::Registry(Key::State, "write", 5)));
        assert_eq!(reg.0.borrow().state.as_ref().unwrap(), &hex(ON));
    }

    #[test]
    fn preview_drag_tracks_stamp_ahead_of_clock() {
        // simulated fast drag while on: stamp advances +1 per write inside the same second and stamp_ahead_s reports it
        let now = Rc::new(Cell::new(1_796_779_000u64));
        let clock = now.clone();
        let reg = FakeRegistry::new(Some(hex(ON)), Some(hex(SET_1200)));
        let mut n = NightLight::with_clock(Box::new(reg.clone()), Box::new(move || (clock.get(), 42)));
        for s in [90u8, 80, 70, 60, 50, 40] {
            n.set_strength_preview(s).unwrap();
        }
        // first write at now (ahead 0), 5 more writes in the same second -> ahead 5
        assert_eq!(n.stamp_ahead_s(), 5);
        // once the clock advances by 1 s per write, ahead stays at 5 (never runs away)
        for s in [35u8, 30, 25, 20, 15, 10] {
            now.set(now.get() + 1);
            n.set_strength_preview(s).unwrap();
            assert_eq!(n.stamp_ahead_s(), 5);
        }
        n.clear_preview().unwrap();
        assert!(!decode_settings(reg.0.borrow().settings.as_ref().unwrap()).unwrap().preview);
    }

    #[test]
    fn mismatch_on_read_back_is_an_error() {
        let (reg, mut n) = light(OFF, SET_1200);
        reg.0.borrow_mut().alter_after_write = true;
        assert_eq!(n.toggle(), Err(NightError::Mismatch(Key::State)));
        assert_eq!(reg.0.borrow().writes, 1, "written once, not again blindly");
        let (reg, mut n) = light(OFF, SET_1200);
        reg.0.borrow_mut().alter_after_write = true;
        assert_eq!(n.set_strength(40), Err(NightError::Mismatch(Key::Settings)));
        assert_eq!(reg.0.borrow().writes, 1);
    }

    /// Strength while on, and the write with the preview flag reads back different: dimlark tries to clear field 70 and,
    /// when the flag stays, says so (pokus B2-07 of the gate).
    #[test]
    fn mismatch_after_the_preview_write_clears_or_reports_the_flag() {
        let (reg, mut n) = light(ON, SET_1200);
        reg.0.borrow_mut().alter_after_write = true;
        let e = n.set_strength(40).unwrap_err();
        assert_eq!(e, NightError::PreviewNotCleared(Box::new(NightError::Mismatch(Key::Settings))));
        assert!(e.text().contains("preview flag could not be cleared"));
        assert_eq!(reg.0.borrow().writes, 2, "the preview write and one try to clear it");
        // a mismatch where the clearing succeeds reports the mismatch alone
        struct AlterFirst(FakeRegistry, Cell<bool>);
        impl Registry for AlterFirst {
            fn read(&self, key: Key) -> Result<Vec<u8>, RegError> {
                self.0.read(key)
            }
            fn write(&mut self, key: Key, data: &[u8]) -> Result<(), RegError> {
                let first = self.1.replace(false);
                self.0 .0.borrow_mut().alter_after_write = first;
                self.0.write(key, data)
            }
        }
        let (reg, _) = light(ON, SET_1200);
        let mut n = NightLight::with_clock(Box::new(AlterFirst(reg.clone(), Cell::new(true))), Box::new(|| (1_796_779_000, 42)));
        assert_eq!(n.set_strength(40), Err(NightError::Mismatch(Key::Settings)));
        assert!(!decode_settings(reg.0.borrow().settings.as_ref().unwrap()).unwrap().preview, "field 70 cleared after the mismatch");
    }

    #[test]
    fn missing_keys_are_never_created() {
        let reg = FakeRegistry::new(None, None);
        let mut n = NightLight::with_clock(Box::new(reg.clone()), Box::new(|| (1, 1)));
        assert_eq!(n.status(), Err(NightError::Missing(Key::State)));
        assert_eq!(n.toggle(), Err(NightError::Missing(Key::State)));
        assert_eq!(n.set_strength(30), Err(NightError::Missing(Key::Settings)));
        assert_eq!(reg.0.borrow().writes, 0);
        assert!(reg.0.borrow().state.is_none());
        let (lines, ok) = status_lines(&reg);
        assert!(!ok);
        assert!(lines.iter().all(|l| l.starts_with("error: ")), "{lines:?}");
        assert!(NightError::Missing(Key::State).text().contains("does not exist"));
    }

    #[test]
    fn demo_registry_and_status_lines() {
        let reg = FakeRegistry::demo(true, 50);
        let n = NightLight::new(Box::new(reg.clone()));
        assert_eq!(n.status().unwrap(), NightStatus { on: true, strength: 50, kelvin: 3850, schedule: false });
        assert!(!NightLight::new(Box::new(FakeRegistry::demo(false, 50))).status().unwrap().on);
        let (lines, ok) = status_lines(&reg);
        assert!(ok);
        assert!(lines[0].starts_with("state: on"), "{lines:?}");
        assert!(lines[1].starts_with("settings: strength 50 % (3850 K), schedule in Windows off"), "{lines:?}");
        assert_eq!(watch_error_text(3, 5), "Windows Night light settings: changes are not watched (error 5), the panel shows the state read on open");
    }

    #[test]
    fn bond_numbers() {
        assert_eq!(bond::varint_bytes(7700), vec![0x94, 0x3c]);
        assert_eq!(bond::varint(&[0xe0, 0x12], 0), Ok((2400, 2)));
        assert_eq!(bond::zigzag_decode(2400), 1200);
        assert_eq!(bond::zigzag_encode(1200), 2400);
        assert_eq!(bond::zigzag_decode(1), -1);
        assert!(bond::varint(&[0x80, 0x80], 0).is_err());
        assert!(bond::varint(&[0xff; 11], 0).is_err());
        // field ids above 5 and above 255
        let (f, end) = bond::fields(&[0xc2, 0x0a, 0x01, 0xe2, 0x2c, 0x01, 0x00, 0x00], 0, 0).unwrap();
        assert_eq!((f[0].id, f[1].id, f[1].typ, end), (10, 300, bond::BOOL, 8));
        // a list of two uint8 and a string
        let (f, _) = bond::fields(&[0x0b, 0x03, 0x02, 0x07, 0x08, 0x29, 0x02, b'h', b'i', 0x00], 0, 0).unwrap();
        assert_eq!((f[0].typ, f[0].end, f[1].id, f[1].end), (bond::LIST, 5, 1, 9));
    }
}
