// Monitors: the list (EnumDisplayMonitors, model from EDID), names by layout and DDC/CI worker threads.
// The window (UI thread) never calls dxva2: every monitor has its own thread that holds its physical handle,
// receives only the latest requested value (at most 1 write per 100 ms) and posts the result to the window with
// PostMessage, with the monitor key (generation, index) and the request order. The thread releases the handle itself with DestroyPhysicalMonitors.
use crate::ffi::*;
use crate::logic::{next_action, Coalescer, WorkerAction};
use std::sync::atomic::{AtomicI32, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

pub const WM_DIM_READ: u32 = WM_APP + 10;
pub const WM_DIM_WRITTEN: u32 = WM_APP + 11;
pub const WM_DIM_ERROR: u32 = WM_APP + 12;
pub const KIND_INIT: usize = 0;
pub const KIND_READ: usize = 1;
pub const KIND_WRITE: usize = 2;

/// Layout of one monitor (Windows coordinates).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Layout {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub primary: bool,
}

#[derive(Clone, Debug, Default)]
pub struct MonitorInfo {
    pub hmon: isize,
    pub layout: Layout,
    /// \\.\DISPLAY1
    pub device: String,
    /// Device ID (stable between runs), the key of the pre-evening brightness.
    pub id: String,
    /// Model from EDID (for example Studio 27), otherwise the Windows description.
    pub model: String,
    /// Brightness for a fake monitor (snapshot and no-DDC modes).
    pub fake_brightness: Option<i32>,
    /// Shared state of a fake monitor for tests (read failures, write duration, concurrent access).
    pub fake: Option<Arc<FakeMonitor>>,
}

/// Fake monitor in a test: brightness, number of reads that will still fail, write duration and a counter of concurrent access.
#[derive(Debug, Default)]
pub struct FakeMonitor {
    pub brightness: AtomicI32,
    pub read_failures: AtomicU32,
    pub write_ms: u64,
    pub concurrent: AtomicUsize,
    pub max_concurrent: AtomicUsize,
    /// A monitor without DDC/CI (demo laptop panel): every read and write fails.
    pub no_ddc: bool,
}

impl FakeMonitor {
    pub fn new(brightness: i32) -> FakeMonitor {
        FakeMonitor { brightness: AtomicI32::new(brightness), ..Default::default() }
    }
    fn access<R>(&self, ms: u64, f: impl FnOnce() -> R) -> R {
        let n = self.concurrent.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_concurrent.fetch_max(n, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(ms));
        let r = f();
        self.concurrent.fetch_sub(1, Ordering::SeqCst);
        r
    }
}

/// Positions by layout, always in English for the config file: the primary one is `main`, the others by position
/// relative to it (`left`, `right`, `top`, `bottom`); equal positions get a number (`left 2`).
pub fn positions_by_layout(m: &[Layout]) -> Vec<String> {
    let hl = m.iter().position(|r| r.primary).unwrap_or(0);
    let p = m.get(hl).copied().unwrap_or_default();
    let mut names: Vec<String> = m
        .iter()
        .enumerate()
        .map(|(i, r)| {
            if i == hl {
                return "main".to_string();
            }
            let s = if r.x + r.w <= p.x {
                "left"
            } else if r.x >= p.x + p.w {
                "right"
            } else if r.y + r.h <= p.y {
                "top"
            } else if r.y >= p.y + p.h {
                "bottom"
            } else {
                // they overlap: by centres
                let dx = (r.x + r.w / 2) - (p.x + p.w / 2);
                let dy = (r.y + r.h / 2) - (p.y + p.h / 2);
                if dx.abs() >= dy.abs() {
                    if dx < 0 {
                        "left"
                    } else {
                        "right"
                    }
                } else if dy < 0 {
                    "top"
                } else {
                    "bottom"
                }
            };
            s.to_string()
        })
        .collect();
    for i in 0..names.len() {
        let same: Vec<usize> = (0..names.len()).filter(|&j| names[j] == names[i]).collect();
        if same.len() > 1 && same[0] == i {
            for (k, &j) in same.iter().enumerate().skip(1) {
                names[j] = format!("{} {}", names[j], k + 1);
            }
        }
    }
    names
}

/// Names by layout: the position from `positions_by_layout` with a capital letter ("Left 2"); the window shows them
/// in its language with `i18n::position_label`.
pub fn name_by_layout(m: &[Layout]) -> Vec<String> {
    positions_by_layout(m)
        .into_iter()
        .map(|p| {
            let (word, number) = p.split_once(' ').map(|(a, b)| (a.to_string(), Some(b.to_string()))).unwrap_or((p.clone(), None));
            let w = match word.as_str() {
                "main" => "Main",
                "left" => "Left",
                "right" => "Right",
                "top" => "Top",
                _ => "Bottom",
            };
            match number {
                Some(n) => format!("{w} {n}"),
                None => w.to_string(),
            }
        })
        .collect()
}

/// Order of the rows by layout: columns left to right, inside a column top to bottom. A column is a group of
/// monitors whose horizontal spans overlap (directly or through another monitor of the group), so a monitor under
/// the main one comes right after it even when its left edge is further left. Returns indexes into `m`.
pub fn layout_order(m: &[Layout]) -> Vec<usize> {
    let n = m.len();
    let mut column: Vec<usize> = (0..n).collect();
    fn root(c: &mut [usize], mut i: usize) -> usize {
        while c[i] != i {
            c[i] = c[c[i]];
            i = c[i];
        }
        i
    }
    for i in 0..n {
        for j in i + 1..n {
            let (a, b) = (m[i], m[j]);
            if a.x < b.x + b.w && b.x < a.x + a.w {
                let (ri, rj) = (root(&mut column, i), root(&mut column, j));
                column[ri] = rj;
            }
        }
    }
    let roots: Vec<usize> = (0..n).map(|i| root(&mut column, i)).collect();
    let left_of = |r: usize| (0..n).filter(|&i| roots[i] == r).map(|i| m[i].x).min().unwrap_or(0);
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by_key(|&i| (left_of(roots[i]), roots[i], m[i].y, m[i].x));
    order
}

/// Order by layout (`layout_order`): left to right, in the same column top to bottom.
pub fn sort_by_layout(v: &mut Vec<MonitorInfo>) {
    let order = layout_order(&v.iter().map(|m| m.layout).collect::<Vec<_>>());
    let mut old: Vec<Option<MonitorInfo>> = std::mem::take(v).into_iter().map(Some).collect();
    v.extend(order.into_iter().filter_map(|i| old[i].take()));
}

/// Rectangle of the layout icon (x, y, width, height) in the units of the icon box.
pub type IconRect = (f32, f32, f32, f32);

/// The layout icon: the monitor rectangles (`rcMonitor`, virtual screen pixels) scaled down into a box `w` x `h`
/// with one scale for both axes (true aspect ratios, positions and offsets), centred, each shrunk by `gap` on every
/// side so neighbours stay apart. Pure: the window draws these rectangles, the tests check them.
pub fn layout_icon(m: &[Layout], w: f32, h: f32, gap: f32) -> Vec<IconRect> {
    if m.is_empty() {
        return Vec::new();
    }
    let min_x = m.iter().map(|r| r.x).min().unwrap_or(0) as f32;
    let max_x = m.iter().map(|r| r.x + r.w).max().unwrap_or(1) as f32;
    let min_y = m.iter().map(|r| r.y).min().unwrap_or(0) as f32;
    let max_y = m.iter().map(|r| r.y + r.h).max().unwrap_or(1) as f32;
    let s = (w / (max_x - min_x).max(1.0)).min(h / (max_y - min_y).max(1.0));
    let ox = (w - (max_x - min_x) * s) / 2.0;
    let oy = (h - (max_y - min_y) * s) / 2.0;
    m.iter()
        .map(|r| {
            let (rw, rh) = (r.w as f32 * s, r.h as f32 * s);
            // shrunk around its centre by one factor (the shorter side loses `gap` on both ends), so the aspect
            // ratio stays true (a 16:9 monitor stays 16:9)
            let short = rw.min(rh);
            let k = if short > 0.0 { (short - 2.0 * gap.min(short / 4.0)) / short } else { 1.0 };
            let (nw, nh) = (rw * k, rh * k);
            (ox + (r.x as f32 - min_x) * s + (rw - nw) / 2.0, oy + (r.y as f32 - min_y) * s + (rh - nh) / 2.0, nw, nh)
        })
        .collect()
}

/// Monitor rectangles as Windows has them (`rcMonitor` from `GetMonitorInfoW`, primary flag), sorted by layout,
/// with the device name. Only EnumDisplayMonitors and GetMonitorInfoW: no EDID, no registry, no dxva2.
pub fn read_layouts() -> Vec<(String, Layout)> {
    let mut hm: Vec<isize> = Vec::new();
    unsafe { EnumDisplayMonitors(0, std::ptr::null(), Some(collect_monitors), &mut hm as *mut Vec<isize> as LPARAM) };
    let mut out: Vec<(String, Layout)> = Vec::new();
    for h in hm {
        unsafe {
            let mut mi: MONITORINFOEXW = std::mem::zeroed();
            mi.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
            if GetMonitorInfoW(h, &mut mi) != 0 {
                let r = mi.rcMonitor;
                out.push((from_wide(&mi.szDevice), Layout { x: r.left, y: r.top, w: r.right - r.left, h: r.bottom - r.top, primary: mi.dwFlags & 1 != 0 }));
            }
        }
    }
    let order = layout_order(&out.iter().map(|o| o.1).collect::<Vec<_>>());
    order.into_iter().map(|i| out[i].clone()).collect()
}

/// Lines for `--list-layout`: device, rectangle, size, primary flag and the position name, in row order.
pub fn print_layouts() -> Vec<String> {
    let l = read_layouts();
    let names = name_by_layout(&l.iter().map(|o| o.1).collect::<Vec<_>>());
    l.iter()
        .zip(names)
        .map(|((dev, r), name)| {
            format!(
                "{dev}  {name}  left {} top {} right {} bottom {}  {} x {}{}",
                r.x,
                r.y,
                r.x + r.w,
                r.y + r.h,
                r.w,
                r.h,
                if r.primary { "  primary" } else { "" }
            )
        })
        .collect()
}

/// Model name from EDID (descriptor 0xFC).
pub fn name_from_edid(edid: &[u8]) -> Option<String> {
    if edid.len() < 128 {
        return None;
    }
    for d in 0..4 {
        let b = &edid[54 + d * 18..72 + d * 18];
        if b[0..3] == [0, 0, 0] && b[3] == 0xFC {
            let t: String = b[5..18].iter().take_while(|&&c| c != 0x0A).map(|&c| c as char).collect();
            let t = t.trim().to_string();
            if !t.is_empty() {
                return Some(t);
            }
        }
    }
    None
}

fn from_wide(p: &[u16]) -> String {
    let n = p.iter().position(|&c| c == 0).unwrap_or(p.len());
    String::from_utf16_lossy(&p[..n])
}

unsafe extern "system" fn collect_monitors(h: isize, _dc: isize, _r: *mut RECT, lp: LPARAM) -> BOOL {
    (*(lp as *mut Vec<isize>)).push(h);
    1
}

/// Real monitors as Windows sees them, sorted by layout. Does not call dxva2.
pub fn detect() -> Vec<MonitorInfo> {
    let mut hm: Vec<isize> = Vec::new();
    unsafe { EnumDisplayMonitors(0, std::ptr::null(), Some(collect_monitors), &mut hm as *mut Vec<isize> as LPARAM) };
    let mut out = Vec::new();
    for h in hm {
        unsafe {
            let mut mi: MONITORINFOEXW = std::mem::zeroed();
            mi.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
            if GetMonitorInfoW(h, &mut mi) == 0 {
                continue;
            }
            let r = mi.rcMonitor;
            let device = from_wide(&mi.szDevice);
            let mut info = MonitorInfo {
                hmon: h,
                layout: Layout { x: r.left, y: r.top, w: r.right - r.left, h: r.bottom - r.top, primary: mi.dwFlags & 1 != 0 },
                device: device.clone(),
                id: device.clone(),
                model: String::new(),
                fake_brightness: None,
                fake: None,
            };
            let mut dd: DISPLAY_DEVICEW = std::mem::zeroed();
            dd.cb = std::mem::size_of::<DISPLAY_DEVICEW>() as u32;
            if EnumDisplayDevicesW(mi.szDevice.as_ptr(), 0, &mut dd, EDD_GET_DEVICE_INTERFACE_NAME) != 0 {
                let id = from_wide(&dd.DeviceID);
                info.model = from_wide(&dd.DeviceString);
                let parts: Vec<&str> = id.split('#').collect();
                if parts.len() >= 3 {
                    let key = format!(r"SYSTEM\CurrentControlSet\Enum\DISPLAY\{}\{}\Device Parameters", parts[1], parts[2]);
                    if let Some(m) = reg_binary(HKEY_LOCAL_MACHINE, &key, "EDID").and_then(|e| name_from_edid(&e)) {
                        info.model = m;
                    }
                }
                if !id.is_empty() {
                    info.id = id;
                }
            }
            out.push(info);
        }
    }
    sort_by_layout(&mut out);
    out
}

// --- Monitor worker thread ---

/// A failed read (or failed monitor open) is retried by the thread itself after these delays (after waking up, monitors
/// do not answer DDC for a while).
pub const RETRY_MS: [u64; 3] = [2_000, 5_000, 15_000];

struct Queue {
    coalescer: Coalescer,
    read: Option<u64>,
    finish: bool,
    finished: bool,
}

/// Queue of a monitor thread (shared with the window); after a monitor change the new thread waits for the old ones to end.
pub struct Shared {
    m: Mutex<Queue>,
    cv: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.m.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// Waits for the thread to end, at most until `until`.
    fn wait(&self, until: Instant) -> bool {
        let mut g = self.lock();
        while !g.finished {
            let t = Instant::now();
            if t >= until {
                return false;
            }
            g = self.cv.wait_timeout(g, until - t).unwrap_or_else(|e| e.into_inner()).0;
        }
        true
    }
}

/// Where the thread sends results (message, wParam, lParam): the window via PostMessageW, a list in tests.
pub type Sender = Arc<dyn Fn(u32, usize, isize) + Send + Sync>;

/// Results to the window via PostMessageW (never SendMessage, the thread does not wait for the UI).
pub fn to_window(hwnd: HWND) -> Sender {
    Arc::new(move |msg, wp, lp| {
        unsafe { PostMessageW(hwnd, msg, wp, lp) };
    })
}

/// Thread of one monitor. Writes are coalesced (the last value wins), a read goes after the writes.
pub struct Worker {
    z: Arc<Shared>,
}

/// wParam of a message: monitor key (generation and index) and the kind of error.
pub fn key(generation: u32, index: usize) -> usize {
    (((generation & 0xFFFF) as usize) << 8) | (index & 0xFF)
}

pub fn unpack_key(wp: usize) -> (u32, usize, usize) {
    (((wp >> 8) & 0xFFFF) as u32, wp & 0xFF, (wp >> 24) & 0xFF)
}

/// lParam: order (upper 32 bits) and the value or error code (lower 32 bits).
pub fn pack(order: u64, v: u32) -> isize {
    (((order & 0xFFFF_FFFF) << 32) | v as u64) as isize
}

pub fn unpack(lp: isize) -> (u64, u32) {
    let u = lp as u64;
    (u >> 32, (u & 0xFFFF_FFFF) as u32)
}

impl Worker {
    /// Starts a monitor thread; `predecessors` are queues of old threads (after a monitor change); the new thread waits
    /// at most 2 s for them to end, so that two threads never talk to one monitor at once.
    /// None = the thread could not start (the window shows it as a monitor error).
    pub fn start(m: &MonitorInfo, send: Sender, key: usize, predecessors: Vec<Arc<Shared>>) -> Option<Worker> {
        let z = Arc::new(Shared { m: Mutex::new(Queue { coalescer: Coalescer::default(), read: None, finish: false, finished: false }), cv: Condvar::new() });
        let z2 = z.clone();
        let hmon = m.hmon;
        let fake = m.fake_brightness.map(|j| m.fake.clone().unwrap_or_else(|| Arc::new(FakeMonitor::new(j))));
        // only DISPLAYn and the model go to the log (logfile.rs)
        let tag = format!("{} {}", m.device.trim_start_matches(r"\\.\"), m.model);
        // 256 KB is only reserved address space; on the first call dxva2 reads the capabilities string of the monitor
        std::thread::Builder::new().stack_size(256 * 1024).spawn(move || run_worker(z2, hmon, fake, send, key, predecessors, tag)).ok()?;
        Some(Worker { z })
    }
    pub fn shared(&self) -> Arc<Shared> {
        self.z.clone()
    }
    pub fn write(&self, order: u64, value: i32) {
        self.z.lock().coalescer.push(order, value);
        self.z.cv.notify_all();
    }
    pub fn read(&self, order: u64) {
        self.z.lock().read = Some(order);
        self.z.cv.notify_all();
    }
    pub fn stop(&self) {
        self.z.lock().finish = true;
        self.z.cv.notify_all();
    }
    /// Waits for the thread to end, at most until `until` (a write to a monitor can take tens of ms).
    pub fn wait(&self, until: Instant) -> bool {
        self.z.wait(until)
    }
}

/// Result of one read or write: Ok(value in %) or Err(error code).
fn read_monitor(phys: &mut Option<PhysicalMonitor>, hmon: isize, fake: &Option<Arc<FakeMonitor>>, range: &mut (u32, u32)) -> Result<u32, u32> {
    if let Some(f) = fake {
        return f.access(15, || {
            if f.no_ddc {
                Err(1)
            } else if f.read_failures.load(Ordering::SeqCst) > 0 {
                f.read_failures.fetch_sub(1, Ordering::SeqCst);
                Err(1)
            } else {
                Ok(f.brightness.load(Ordering::SeqCst) as u32)
            }
        });
    }
    // the monitor could not be opened (for example right after waking up): try again
    if phys.is_none() {
        *phys = Some(PhysicalMonitor::from_hmonitor(hmon).map_err(|e| e.max(1))?);
    }
    let f = phys.as_ref().ok_or(1u32)?;
    let (mn, cur, mx) = f.brightness().map_err(|e| e.max(1))?;
    if mx <= mn {
        return Err(1);
    }
    *range = (mn, mx);
    Ok(((cur.saturating_sub(mn)) as f64 * 100.0 / (mx - mn) as f64).round() as u32)
}

/// Percent to a DDC value in the monitor's range (0 % = the monitor's minimum).
fn raw_value((min, max): (u32, u32), v: i32) -> u32 {
    min + ((v.clamp(0, 100) as f64) * max.saturating_sub(min) as f64 / 100.0).round() as u32
}

fn write_monitor(phys: &mut Option<PhysicalMonitor>, hmon: isize, fake: &Option<Arc<FakeMonitor>>, range: (u32, u32), v: i32) -> Result<(), u32> {
    if let Some(f) = fake {
        let ms = if f.write_ms > 0 { f.write_ms } else { 40 };
        if f.no_ddc {
            return f.access(ms, || Err(1));
        }
        f.access(ms, || f.brightness.store(v, Ordering::SeqCst));
        return Ok(());
    }
    if phys.is_none() {
        *phys = Some(PhysicalMonitor::from_hmonitor(hmon).map_err(|e| e.max(1))?);
    }
    let f = phys.as_ref().ok_or(1u32)?;
    let raw = raw_value(range, v);
    let mut error = 0;
    for m in &f.0 {
        if unsafe { SetMonitorBrightness(m.hPhysicalMonitor, raw) } == 0 {
            error = unsafe { GetLastError() }.max(1);
        }
    }
    if error == 0 {
        Ok(())
    } else {
        Err(error)
    }
}

fn run_worker(z: Arc<Shared>, hmon: isize, fake: Option<Arc<FakeMonitor>>, send: Sender, key: usize, predecessors: Vec<Arc<Shared>>, tag: String) {
    let logfile = |t: String| {
        if fake.is_none() {
            crate::logfile::write(&t);
        }
    };
    // the old thread may still be in the middle of a write to the same monitor (monitor change)
    let until = Instant::now() + Duration::from_secs(2);
    for p in &predecessors {
        p.wait(until);
    }
    drop(predecessors);
    let start = Instant::now();
    let now = || start.elapsed().as_millis() as u64;
    // handles are released in Drop (PhysicalMonitor) even if the thread ends other than at the end of the loop
    let mut phys: Option<PhysicalMonitor> = None;
    if fake.is_none() {
        match PhysicalMonitor::from_hmonitor(hmon) {
            Ok(f) => phys = Some(f),
            Err(e) => {
                logfile(format!("{tag}: monitor cannot be opened, error {e}"));
                send(WM_DIM_ERROR, key | (KIND_INIT << 24), pack(0, e.max(1)))
            }
        }
    }
    let mut range = (0u32, 100u32);
    // retry of a failed read: (order, when, next attempt)
    let mut retry: Option<(u64, u64, usize)> = None;
    loop {
        let action = {
            let mut g = z.lock();
            loop {
                let t = now();
                if let Some((p, when, _)) = retry {
                    if t >= when && g.read.is_none() && !g.finish {
                        g.read = Some(p);
                    }
                }
                let f = &mut *g;
                let a = next_action(&mut f.coalescer, &mut f.read, f.finish, t);
                let pending = match a {
                    WorkerAction::Wait(ms) => Some(ms),
                    WorkerAction::Nothing => retry.filter(|_| !g.finish).map(|(_, when, _)| when.saturating_sub(t).max(1)),
                    _ => break a,
                };
                g = match pending {
                    Some(ms) => z.cv.wait_timeout(g, Duration::from_millis(ms)).unwrap_or_else(|e| e.into_inner()).0,
                    None if g.finish => break WorkerAction::End,
                    None => z.cv.wait(g).unwrap_or_else(|e| e.into_inner()),
                };
            }
        };
        match action {
            WorkerAction::Read(p) => {
                let attempt = match retry.take() {
                    Some((after, _, k)) if after == p => k,
                    _ => 0,
                };
                let t0 = Instant::now();
                let r = read_monitor(&mut phys, hmon, &fake, &mut range);
                let ms = t0.elapsed().as_millis();
                match r {
                    Ok(pct) => {
                        logfile(format!("{tag}: read {pct}% (range {} to {}) in {ms} ms", range.0, range.1));
                        send(WM_DIM_READ, key, pack(p, pct))
                    }
                    Err(e) => {
                        logfile(format!("{tag}: read failed, error {e}, in {ms} ms"));
                        send(WM_DIM_ERROR, key | (KIND_READ << 24), pack(p, e));
                        if let Some(&o) = RETRY_MS.get(attempt) {
                            retry = Some((p, now() + o, attempt + 1));
                        }
                    }
                }
            }
            WorkerAction::Write(p, v) => {
                let v = crate::logic::clamp(v);
                let t0 = Instant::now();
                let r = write_monitor(&mut phys, hmon, &fake, range, v);
                let ms = t0.elapsed().as_millis();
                let raw = raw_value(range, v);
                match r {
                    Ok(()) => {
                        logfile(format!("{tag}: write {v}% (DDC {raw}) ok in {ms} ms"));
                        send(WM_DIM_WRITTEN, key, pack(p, v as u32))
                    }
                    Err(e) => {
                        logfile(format!("{tag}: write {v}% (DDC {raw}) failed, error {e}, in {ms} ms"));
                        send(WM_DIM_ERROR, key | (KIND_WRITE << 24), pack(p, e))
                    }
                }
            }
            WorkerAction::End => break,
            WorkerAction::Wait(_) | WorkerAction::Nothing => {}
        }
    }
    drop(phys);
    z.lock().finished = true;
    z.cv.notify_all();
}

// --- Direct read and write probe from the command line (no window) ---

struct PhysicalMonitor(Vec<PHYSICAL_MONITOR>);

impl PhysicalMonitor {
    fn from_hmonitor(hmon: isize) -> Result<PhysicalMonitor, u32> {
        unsafe {
            let mut n = 0u32;
            if GetNumberOfPhysicalMonitorsFromHMONITOR(hmon, &mut n) == 0 || n == 0 {
                return Err(GetLastError());
            }
            let mut v: Vec<PHYSICAL_MONITOR> = (0..n).map(|_| std::mem::zeroed()).collect();
            if GetPhysicalMonitorsFromHMONITOR(hmon, n, v.as_mut_ptr()) == 0 {
                return Err(GetLastError());
            }
            Ok(PhysicalMonitor(v))
        }
    }
    fn brightness(&self) -> Result<(u32, u32, u32), u32> {
        let (mut a, mut b, mut c) = (0, 0, 0);
        if unsafe { GetMonitorBrightness(self.0[0].hPhysicalMonitor, &mut a, &mut b, &mut c) } == 0 {
            return Err(unsafe { GetLastError() });
        }
        Ok((a, b, c))
    }
    fn set(&self, v: u32) -> Result<(), u32> {
        if unsafe { SetMonitorBrightness(self.0[0].hPhysicalMonitor, v) } == 0 {
            return Err(unsafe { GetLastError() });
        }
        Ok(())
    }
}

impl Drop for PhysicalMonitor {
    fn drop(&mut self) {
        unsafe { DestroyPhysicalMonitors(self.0.len() as u32, self.0.as_ptr()) };
    }
}

/// --citaj: brightness of all monitors (read only).
pub fn print_brightness() -> Vec<String> {
    let m = detect();
    let names = name_by_layout(&m.iter().map(|x| x.layout).collect::<Vec<_>>());
    m.iter()
        .zip(names)
        .map(|(x, name)| {
            let r = PhysicalMonitor::from_hmonitor(x.hmon).and_then(|f| f.brightness());
            match r {
                Ok((a, b, c)) => format!("{name} {} ({}): brightness {b}%, range {a} to {c}", x.model, x.device),
                Err(e) => format!("{name} {} ({}): brightness cannot be read, GetLastError 0x{e:08X} ({e})", x.model, x.device),
            }
        })
        .collect()
}

/// --probe-write: main monitor +2 % (at 99 and 100 -2 %), back to the original value after a second.
pub fn probe_write() -> Result<String, String> {
    let m = detect();
    let hl = m.iter().find(|x| x.layout.primary).ok_or("main monitor not found")?;
    let f = PhysicalMonitor::from_hmonitor(hl.hmon).map_err(|e| format!("GetPhysicalMonitorsFromHMONITOR failed, GetLastError 0x{e:08X} ({e})"))?;
    let (mn, original, mx) = f.brightness().map_err(|e| format!("GetMonitorBrightness failed, GetLastError 0x{e:08X} ({e})"))?;
    let target = if original + 2 <= mx { original + 2 } else { original - 2 };
    let mut out = vec![format!("{} ({}): original brightness {original} (range {mn} to {mx}), probe {target}", hl.model, hl.device)];
    let t0 = Instant::now();
    let r = f.set(target);
    out.push(match r {
        Ok(()) => format!("SetMonitorBrightness({target}) ok in {} ms", t0.elapsed().as_millis()),
        Err(e) => format!("SetMonitorBrightness({target}) failed, GetLastError 0x{e:08X} ({e})"),
    });
    std::thread::sleep(Duration::from_millis(800));
    if r.is_ok() {
        out.push(match f.brightness() {
            Ok((_, b, _)) => format!("read after the write {b}"),
            Err(e) => format!("read after the write failed, GetLastError 0x{e:08X}"),
        });
    }
    let t1 = Instant::now();
    let back = f.set(original);
    out.push(match back {
        Ok(()) => format!("back SetMonitorBrightness({original}) ok in {} ms", t1.elapsed().as_millis()),
        Err(e) => format!("back SetMonitorBrightness({original}) failed, GetLastError 0x{e:08X} ({e})"),
    });
    std::thread::sleep(Duration::from_millis(500));
    out.push(match f.brightness() {
        Ok((_, b, _)) => format!("read at the end {b}"),
        Err(e) => format!("read at the end failed, GetLastError 0x{e:08X}"),
    });
    let text = out.join("\n");
    if r.is_err() || back.is_err() {
        Err(text)
    } else {
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_demo_monitors() {
        let m = crate::demo::monitors(crate::demo::Demo::default());
        assert_eq!(m.len(), 3);
        let names = name_by_layout(&m.iter().map(|x| x.layout).collect::<Vec<_>>());
        assert_eq!(names, vec!["Left", "Main", "Bottom"]);
        assert_eq!(m.iter().map(|x| x.model.as_str()).collect::<Vec<_>>(), vec!["Office 24", "Studio 27", "Laptop panel"]);
        assert_eq!(m.iter().map(|x| x.fake_brightness.unwrap()).collect::<Vec<_>>(), vec![55, 70, 0]);
        assert_eq!(m[1].id, "DEMO1");
    }

    /// The demo monitor without DDC/CI fails reads and writes and never opens a physical monitor.
    #[test]
    fn monitor_without_ddc_fails() {
        let f = Some(Arc::new(FakeMonitor { no_ddc: true, ..Default::default() }));
        let mut phys = None;
        let mut range = (0, 100);
        assert_eq!(read_monitor(&mut phys, -3, &f, &mut range), Err(1));
        assert_eq!(write_monitor(&mut phys, -3, &f, range, 40), Err(1));
        assert!(phys.is_none());
    }

    #[test]
    fn names_other_layout() {
        let r = |x, y, primary| Layout { x, y, w: 1920, h: 1080, primary };
        assert_eq!(name_by_layout(&[r(0, 0, true), r(1920, 0, false)]), vec!["Main", "Right"]);
        assert_eq!(name_by_layout(&[r(-1920, 0, false), r(0, 0, true), r(0, 1080, false)]), vec!["Left", "Main", "Bottom"]);
        assert_eq!(name_by_layout(&[r(-3840, 0, false), r(-1920, 0, false), r(0, 0, true)]), vec!["Left", "Left 2", "Main"]);
        assert_eq!(name_by_layout(&[r(0, 0, true)]), vec!["Main"]);
    }

    #[test]
    fn edid_name() {
        let mut e = vec![0u8; 128];
        e[72..77].copy_from_slice(&[0, 0, 0, 0xFC, 0]);
        e[77..90].copy_from_slice(b"Studio 27\n   ");
        assert_eq!(name_from_edid(&e), Some("Studio 27".into()));
        assert_eq!(name_from_edid(&e[..100]), None);
        assert_eq!(name_from_edid(&[0u8; 128]), None);
    }

    #[test]
    fn message_batches() {
        assert_eq!(unpack(pack(7, 66)), (7, 66));
        assert_eq!(unpack(pack(0xFFFF_FFFF, 0xC026_2582)), (0xFFFF_FFFF, 0xC026_2582));
        assert_eq!(unpack_key(key(3, 2) | (KIND_WRITE << 24)), (3, 2, KIND_WRITE));
    }

    type Messages = Arc<Mutex<Vec<(u32, usize, u64, u32)>>>;

    /// Thread that collects messages (instead of a window): (message, kind, order, value).
    fn start_with_collect(m: &MonitorInfo, predecessors: Vec<Arc<Shared>>) -> (Worker, Messages) {
        let s: Messages = Arc::new(Mutex::new(Vec::new()));
        let s2 = s.clone();
        let send: Sender = Arc::new(move |msg, wp, lp| {
            let (p, v) = unpack(lp);
            s2.lock().unwrap().push((msg, unpack_key(wp).2, p, v));
        });
        (Worker::start(m, send, key(1, 0), predecessors).unwrap(), s)
    }

    fn fake(brightness: i32, f: FakeMonitor) -> (MonitorInfo, Arc<FakeMonitor>) {
        let f = Arc::new(f);
        f.brightness.store(brightness, Ordering::SeqCst);
        let mut m = crate::demo::monitors(crate::demo::Demo::default())[0].clone();
        m.fake_brightness = Some(brightness);
        m.fake = Some(f.clone());
        (m, f)
    }

    /// Fake monitor, order and values of messages: fast writes are coalesced (the last one, 59, wins),
    /// the read after the write returns 59 and the thread ends on request.
    #[test]
    fn fake_monitor_thread() {
        let (m, f) = fake(57, FakeMonitor::default());
        let (w, s) = start_with_collect(&m, Vec::new());
        // the first write goes through, the others wait for the 100 ms gap and meanwhile a read request arrives
        w.write(1, 20);
        std::thread::sleep(Duration::from_millis(60));
        for (i, v) in (21..60).enumerate() {
            w.write(i as u64 + 2, v);
        }
        w.read(100);
        std::thread::sleep(Duration::from_millis(400));
        w.stop();
        assert!(w.wait(Instant::now() + Duration::from_secs(2)), "the thread ended");
        let s = s.lock().unwrap().clone();
        let writes: Vec<&(u32, usize, u64, u32)> = s.iter().filter(|x| x.0 == WM_DIM_WRITTEN).collect();
        assert!(writes.len() <= 3, "coalesced writes: {s:?}");
        assert_eq!(writes.last().map(|x| (x.2, x.3)), Some((40, 59)), "the last value wins");
        let i_write = s.iter().rposition(|x| x.0 == WM_DIM_WRITTEN).unwrap();
        let i_read = s.iter().position(|x| x.0 == WM_DIM_READ).expect("a read arrived");
        assert!(i_read > i_write, "the read comes after the last write: {s:?}");
        assert_eq!((s[i_read].2, s[i_read].3), (100, 59));
        assert_eq!(f.brightness.load(Ordering::SeqCst), 59);
    }

    /// A read that fails (the monitor does not answer yet after waking up) is retried by the thread itself.
    #[test]
    fn failed_read_is_retried() {
        let (m, _f) = fake(66, FakeMonitor { read_failures: AtomicU32::new(1), ..Default::default() });
        let (w, s) = start_with_collect(&m, Vec::new());
        w.read(7);
        let until = Instant::now() + Duration::from_secs(3);
        while Instant::now() < until && !s.lock().unwrap().iter().any(|x| x.0 == WM_DIM_READ) {
            std::thread::sleep(Duration::from_millis(20));
        }
        w.stop();
        w.wait(Instant::now() + Duration::from_secs(2));
        let s = s.lock().unwrap().clone();
        assert_eq!(s.first().map(|x| (x.0, x.1)), Some((WM_DIM_ERROR, KIND_READ)), "{s:?}");
        assert!(s.contains(&(WM_DIM_READ, 0, 7, 66)), "a read arrived within 3 s: {s:?}");
    }

    /// A fast write and an immediate stop: the last value still gets written to the monitor.
    #[test]
    fn last_write_on_exit() {
        let (m, f) = fake(57, FakeMonitor::default());
        let (w, _s) = start_with_collect(&m, Vec::new());
        w.write(1, 50);
        w.write(2, 60);
        w.stop();
        assert!(w.wait(Instant::now() + Duration::from_secs(2)));
        assert_eq!(f.brightness.load(Ordering::SeqCst), 60);
    }

    /// After a monitor change the new thread does not talk to the monitor until the old one finishes its write.
    #[test]
    fn old_and_new_worker_not_at_once() {
        let (m, f) = fake(57, FakeMonitor { write_ms: 200, ..Default::default() });
        let (old, _s1) = start_with_collect(&m, Vec::new());
        old.write(1, 50);
        std::thread::sleep(Duration::from_millis(30));
        old.stop();
        let (new, s2) = start_with_collect(&m, vec![old.shared()]);
        new.read(2);
        std::thread::sleep(Duration::from_millis(400));
        new.stop();
        assert!(new.wait(Instant::now() + Duration::from_secs(2)));
        assert_eq!(f.max_concurrent.load(Ordering::SeqCst), 1, "concurrent access to the monitor");
        assert!(s2.lock().unwrap().iter().any(|x| x.0 == WM_DIM_READ && x.3 == 50), "the new thread read the written brightness");
    }

    /// Positions for config.json are English and independent of the window language.
    #[test]
    fn positions_are_english() {
        let r = |x, y, primary| Layout { x, y, w: 1920, h: 1080, primary };
        assert_eq!(positions_by_layout(&[r(-1920, 0, false), r(0, -1080, false), r(0, 0, true)]), vec!["left", "top", "main"]);
        assert_eq!(positions_by_layout(&[r(-3840, 0, false), r(-1920, 0, false), r(0, 0, true), r(0, 1080, false)]), vec!["left", "left 2", "main", "bottom"]);
        assert_eq!(positions_by_layout(&[r(0, 0, true), r(1920, 0, false)]), vec!["main", "right"]);
    }

    // --- layout icons (pokyn 8. 12. 12:35: always the Windows layout) ---

    fn l(x: i32, y: i32, w: i32, h: i32, primary: bool) -> Layout {
        Layout { x, y, w, h, primary }
    }

    /// What the window does with the rectangles of `GetMonitorInfoW`: row order, names, icon rectangles (box 34 x 26, no gap).
    fn rows(m: &[Layout]) -> (Vec<Layout>, Vec<String>, Vec<IconRect>) {
        let sorted: Vec<Layout> = layout_order(m).into_iter().map(|i| m[i]).collect();
        let names = name_by_layout(&sorted);
        let icon = layout_icon(&sorted, 34.0, 26.0, 0.0);
        (sorted, names, icon)
    }

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.01
    }

    /// Every icon rectangle is the monitor rectangle times one scale plus one offset (exact miniature).
    fn is_miniature(m: &[Layout], icon: &[IconRect]) -> f32 {
        let s = icon[0].2 / m[0].w as f32;
        let (ox, oy) = (icon[0].0 - m[0].x as f32 * s, icon[0].1 - m[0].y as f32 * s);
        for (r, i) in m.iter().zip(icon) {
            assert!(near(i.0, ox + r.x as f32 * s) && near(i.1, oy + r.y as f32 * s), "{r:?} {i:?}");
            assert!(near(i.2, r.w as f32 * s) && near(i.3, r.h as f32 * s), "{r:?} {i:?}");
            assert!(i.0 >= -0.01 && i.1 >= -0.01 && i.0 + i.2 <= 34.01 && i.1 + i.3 <= 26.01, "inside the box {i:?}");
        }
        s
    }

    #[test]
    fn layout_two_side_by_side() {
        let (m, names, icon) = rows(&[l(1920, 0, 1920, 1080, false), l(0, 0, 1920, 1080, true)]);
        assert_eq!(names, vec!["Main", "Right"]);
        assert_eq!(m[0].x, 0);
        is_miniature(&m, &icon);
        assert!(near(icon[0].0, 0.0) && near(icon[0].2, 17.0) && near(icon[1].0, 17.0), "{icon:?}");
        assert!(near(icon[0].1, icon[1].1) && near(icon[0].2 / icon[0].3, 16.0 / 9.0));
    }

    #[test]
    fn layout_two_stacked() {
        let (m, names, icon) = rows(&[l(0, 0, 1920, 1080, true), l(0, -1080, 1920, 1080, false)]);
        assert_eq!(names, vec!["Top", "Main"], "same column: top to bottom");
        is_miniature(&m, &icon);
        assert!(near(icon[0].1, 0.0) && near(icon[0].3, 13.0) && near(icon[1].1, 13.0), "{icon:?}");
        // a monitor under the main one, its left edge further left: still the same column, after the main one
        let (_, names, _) = rows(&[l(-300, 1080, 1920, 1080, false), l(0, 0, 1920, 1080, true)]);
        assert_eq!(names, vec!["Main", "Bottom"]);
    }

    #[test]
    fn layout_three_in_l() {
        let (m, names, icon) = rows(&[l(1920, 0, 1920, 1080, false), l(0, 1080, 1920, 1080, false), l(0, 0, 1920, 1080, true)]);
        assert_eq!(names, vec!["Main", "Bottom", "Right"], "first column top to bottom, then the next column");
        is_miniature(&m, &icon);
        // the empty bottom right corner stays empty: nothing below the right monitor
        assert!(near(icon[2].1, icon[0].1) && near(icon[1].1, icon[0].1 + icon[0].3));
    }

    #[test]
    fn layout_left_with_negative_coordinates() {
        let (m, names, icon) = rows(&[l(0, 0, 1920, 1080, true), l(-2560, -200, 2560, 1440, false)]);
        assert_eq!(names, vec!["Left", "Main"]);
        assert_eq!((m[0].x, m[0].y), (-2560, -200));
        let s = is_miniature(&m, &icon);
        assert!(near(icon[0].0, 0.0), "the leftmost monitor starts at the left of the box");
        assert!(near(icon[1].1 - icon[0].1, 200.0 * s), "vertical offset kept");
        assert!(near(icon[1].0 - icon[0].0, 2560.0 * s));
    }

    #[test]
    fn layout_portrait_monitor() {
        let (m, names, icon) = rows(&[l(0, 0, 2560, 1440, true), l(-1080, -240, 1080, 1920, false), l(640, 1440, 1920, 1200, false)]);
        assert_eq!(names, vec!["Left", "Main", "Bottom"]);
        is_miniature(&m, &icon);
        assert!(icon[0].3 > icon[0].2 && near(icon[0].3 / icon[0].2, 1920.0 / 1080.0), "portrait stays portrait {:?}", icon[0]);
        assert!(icon[1].2 > icon[1].3);
    }

    #[test]
    fn layout_different_resolutions() {
        let (m, names, icon) = rows(&[l(0, 0, 3840, 2160, true), l(3840, 540, 1920, 1080, false)]);
        assert_eq!(names, vec!["Main", "Right"]);
        let s = is_miniature(&m, &icon);
        assert!(near(icon[1].2 * 2.0, icon[0].2) && near(icon[1].3 * 2.0, icon[0].3), "a 1080p monitor is half of a 4K one");
        assert!(near(icon[1].1 - icon[0].1, 540.0 * s));
    }

    /// The process is per-monitor DPI aware (V2), so `rcMonitor` is in physical pixels at any scaling, as in Settings >
    /// Display: a 4K monitor at 150 % stays 3840 x 2160 next to a 1080p at 100 %. The window draws the icon box in CSS
    /// units times its scale: at 150 % the rectangles are the same miniature, 1.5 times bigger.
    #[test]
    fn layout_dpi_100_and_150() {
        let m = [l(-3840, 0, 3840, 2160, false), l(0, 0, 1920, 1080, true)];
        let (sorted, names, icon) = rows(&m);
        assert_eq!(names, vec!["Left", "Main"]);
        is_miniature(&sorted, &icon);
        assert!(near(icon[0].2, icon[1].2 * 2.0), "physical sizes, not divided by the scaling");
        for gap in [0.0, 0.9] {
            let at100 = layout_icon(&sorted, 34.0, 26.0, gap);
            let at150 = layout_icon(&sorted, 51.0, 39.0, gap * 1.5);
            for (a, b) in at100.iter().zip(&at150) {
                assert!(near(a.0 * 1.5, b.0) && near(a.1 * 1.5, b.1) && near(a.2 * 1.5, b.2) && near(a.3 * 1.5, b.3), "{a:?} {b:?}");
            }
        }
    }

    /// The gap shrinks every rectangle around its centre with its aspect ratio kept, never below half of a tiny
    /// rectangle; no monitors, no icon.
    #[test]
    fn layout_gap_and_edge_cases() {
        let m = [l(0, 0, 1920, 1080, true), l(1920, 0, 1920, 1080, false)];
        let plain = layout_icon(&m, 34.0, 26.0, 0.0);
        let gap = layout_icon(&m, 34.0, 26.0, 0.9);
        // the shorter side (height) loses 0.9 on both ends, the width the same share: aspect ratio and centre stay
        assert!(near(gap[0].3, plain[0].3 - 1.8) && near(gap[0].1, plain[0].1 + 0.9), "{gap:?} {plain:?}");
        assert!(near(gap[0].2 / gap[0].3, 16.0 / 9.0), "16:9 stays 16:9: {gap:?}");
        assert!(near(gap[0].0 + gap[0].2 / 2.0, plain[0].0 + plain[0].2 / 2.0));
        assert!(gap[0].0 + gap[0].2 < gap[1].0, "neighbours stay apart");
        assert!(layout_icon(&[], 34.0, 26.0, 0.9).is_empty());
        let tiny = layout_icon(&[l(0, 0, 10000, 100, true), l(0, 100, 10, 10, false)], 34.0, 26.0, 0.9);
        assert!(tiny.iter().all(|r| r.2 > 0.0 && r.3 > 0.0), "{tiny:?}");
        assert_eq!(layout_order(&[l(0, 0, 1920, 1080, true)]), vec![0]);
    }

    /// The demo draws its icons with the same code from made-up rectangles: a portrait monitor left of the main one with
    /// negative coordinates.
    #[test]
    fn demo_uses_the_same_icon_code() {
        let d = crate::demo::monitors(crate::demo::Demo::default());
        let m: Vec<Layout> = d.iter().map(|x| x.layout).collect();
        let (sorted, names, icon) = rows(&m);
        assert_eq!(sorted, m, "the demo list is already in row order");
        assert_eq!(names, vec!["Left", "Main", "Bottom"]);
        assert!(m[0].x < 0 && m[0].y < 0 && m[0].h > m[0].w);
        is_miniature(&sorted, &icon);
    }
}
