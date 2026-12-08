// Short log in log.txt next to the settings: what the app sends to which monitor,
// the result and the time. No sensitive data (only \\.\DISPLAYn, model, percentages, error code and time). At ~256 kB
// the file moves to log.1.txt (the older one is overwritten), so there are at most about 512 kB on disk.
// Enabled only in normal mode; tests and test modes write nothing.
use crate::ffi::{GetLocalTime, SYSTEMTIME};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub const LIMIT: u64 = 256 * 1024;

static PATH: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Enables logging to the file `path` (normal mode).
pub fn enable(path: PathBuf) {
    if let Ok(mut g) = PATH.lock() {
        *g = Some(path);
    }
}

/// One line with a timestamp; silently does nothing if logging is off or the file cannot be written. The lock is held
/// during the write too, so lines from monitor threads do not interleave.
pub fn write(text: &str) {
    let Ok(g) = PATH.lock() else { return };
    if let Some(c) = g.as_ref() {
        let _ = write_to(c, &format!("{} {}", timestamp(), text), LIMIT);
    }
}

/// Appends a line; if the file would exceed `limit`, moves it to log.1.txt first.
pub fn write_to(path: &Path, line: &str, limit: u64) -> std::io::Result<()> {
    if let Ok(m) = std::fs::metadata(path) {
        if m.len() + line.len() as u64 + 2 > limit {
            let old = path.with_file_name("log.1.txt");
            let _ = std::fs::remove_file(&old);
            std::fs::rename(path, &old)?;
        }
    } else if let Some(p) = path.parent() {
        std::fs::create_dir_all(p)?;
    }
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
    f.write_all(format!("{line}\r\n").as_bytes())
}

/// Local time "2026-12-08 01:02:03.456".
pub fn timestamp() -> String {
    let mut st = SYSTEMTIME::default();
    unsafe { GetLocalTime(&mut st) };
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}", st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond, st.wMilliseconds)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_and_rotation() {
        let d = crate::config::test_dir("log");
        let c = d.join("log.txt");
        write_to(&c, "write DISPLAY2 Studio 27 78% (DDC 78): ok in 55 ms", 300).unwrap();
        write_to(&c, "read DISPLAY2 Studio 27: 78%", 300).unwrap();
        let t = std::fs::read_to_string(&c).unwrap();
        assert_eq!(t.lines().count(), 2);
        assert!(t.starts_with("write DISPLAY2"), "{t}");
        // more lines exceed 300 B: the file moves to log.1.txt and a new one starts empty
        for i in 0..10 {
            write_to(&c, &format!("line {i} {}", "x".repeat(40)), 300).unwrap();
        }
        let new = std::fs::metadata(&c).unwrap().len();
        let old = std::fs::metadata(d.join("log.1.txt")).unwrap().len();
        assert!(new <= 300 && old <= 300, "{new} {old}");
        assert!(std::fs::read_to_string(&c).unwrap().contains("line 9"));
        // only two files on disk
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 2);
    }

    #[test]
    fn timestamp_has_format() {
        let c = timestamp();
        assert_eq!(c.len(), 23, "{c}");
        assert_eq!(&c[4..5], "-");
        assert_eq!(&c[19..20], ".");
    }
}
