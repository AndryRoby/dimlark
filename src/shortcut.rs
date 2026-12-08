// Shortcut file over COM (IShellLinkW and IPersistFile) without crates: the "Start with Windows" switch creates or
// deletes only the app's shortcut in %APPDATA%\Microsoft\Windows\Start Menu\Programs\Startup.
use crate::ffi::*;
use std::ffi::c_void;
use std::path::{Path, PathBuf};

const CLSID_SHELL_LINK: GUID = GUID { d1: 0x0002_1401, d2: 0, d3: 0, d4: [0xC0, 0, 0, 0, 0, 0, 0, 0x46] };
const IID_ISHELL_LINK_W: GUID = GUID { d1: 0x0002_14F9, d2: 0, d3: 0, d4: [0xC0, 0, 0, 0, 0, 0, 0, 0x46] };
const IID_IPERSIST_FILE: GUID = GUID { d1: 0x0000_010B, d2: 0, d3: 0, d4: [0xC0, 0, 0, 0, 0, 0, 0, 0x46] };

/// Function from the virtual method table of a COM object.
unsafe fn method(obj: *mut c_void, i: usize) -> *const c_void {
    let vt = *(obj as *const *const *const c_void);
    *vt.add(i)
}

unsafe fn release(obj: *mut c_void) {
    if !obj.is_null() {
        let f: unsafe extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(method(obj, 2));
        f(obj);
    }
}

/// Description of the shortcut.
pub const CAPTION: &str = "dimlark: monitor brightness";

/// The Startup folder (None without APPDATA and USERPROFILE).
pub fn startup_dir() -> Option<PathBuf> {
    let roaming = crate::config::data_dir()?.parent()?.to_path_buf();
    Some(roaming.join(r"Microsoft\Windows\Start Menu\Programs\Startup"))
}

pub fn startup_shortcut() -> Option<PathBuf> {
    Some(startup_dir()?.join("dimlark.lnk"))
}

/// Creates the shortcut `lnk` to `target` (working folder = the target's folder, icon `icon` if it exists).
pub fn create(shortcut: &Path, target: &Path, icon: Option<&Path>, caption: &str) -> Result<(), String> {
    unsafe {
        let init = CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED);
        let res = (|| {
            let mut sl: *mut c_void = std::ptr::null_mut();
            let hr = CoCreateInstance(&CLSID_SHELL_LINK, std::ptr::null_mut(), CLSCTX_INPROC_SERVER, &IID_ISHELL_LINK_W, &mut sl);
            if hr < 0 || sl.is_null() {
                return Err(format!("CoCreateInstance(ShellLink) 0x{hr:08X}"));
            }
            let set = |i: usize, t: &[u16]| -> i32 {
                let f: unsafe extern "system" fn(*mut c_void, *const u16) -> i32 = std::mem::transmute(method(sl, i));
                f(sl, t.as_ptr())
            };
            let mut hr = set(20, &w(target.as_os_str()));
            if let Some(d) = target.parent() {
                hr = hr.min(set(9, &w(d.as_os_str())));
            }
            hr = hr.min(set(7, &ws(caption)));
            if let Some(i) = icon.filter(|p| p.exists()) {
                let f: unsafe extern "system" fn(*mut c_void, *const u16, i32) -> i32 = std::mem::transmute(method(sl, 17));
                hr = hr.min(f(sl, w(i.as_os_str()).as_ptr(), 0));
            }
            if hr < 0 {
                release(sl);
                return Err(format!("IShellLinkW 0x{hr:08X}"));
            }
            let mut pf: *mut c_void = std::ptr::null_mut();
            let qi: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32 = std::mem::transmute(method(sl, 0));
            let hr = qi(sl, &IID_IPERSIST_FILE, &mut pf);
            if hr < 0 || pf.is_null() {
                release(sl);
                return Err(format!("IPersistFile 0x{hr:08X}"));
            }
            let save: unsafe extern "system" fn(*mut c_void, *const u16, BOOL) -> i32 = std::mem::transmute(method(pf, 6));
            let hr = save(pf, w(shortcut.as_os_str()).as_ptr(), 1);
            release(pf);
            release(sl);
            if hr < 0 {
                return Err(format!("IPersistFile::Save 0x{hr:08X}"));
            }
            Ok(())
        })();
        if init >= 0 {
            CoUninitialize();
        }
        res
    }
}

/// Target path of the shortcut `lnk` (None = the file does not exist or is not a readable shortcut).
pub fn read_target(shortcut: &Path) -> Option<PathBuf> {
    if !shortcut.exists() {
        return None;
    }
    unsafe {
        let init = CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED);
        let res = (|| {
            let mut sl: *mut c_void = std::ptr::null_mut();
            let hr = CoCreateInstance(&CLSID_SHELL_LINK, std::ptr::null_mut(), CLSCTX_INPROC_SERVER, &IID_ISHELL_LINK_W, &mut sl);
            if hr < 0 || sl.is_null() {
                return None;
            }
            let mut pf: *mut c_void = std::ptr::null_mut();
            let qi: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32 = std::mem::transmute(method(sl, 0));
            if qi(sl, &IID_IPERSIST_FILE, &mut pf) < 0 || pf.is_null() {
                release(sl);
                return None;
            }
            // IPersistFile::Load (STGM_READ = 0), then IShellLinkW::GetPath with SLGP_RAWPATH (4)
            let load: unsafe extern "system" fn(*mut c_void, *const u16, u32) -> i32 = std::mem::transmute(method(pf, 5));
            let hr = load(pf, w(shortcut.as_os_str()).as_ptr(), 0);
            release(pf);
            if hr < 0 {
                release(sl);
                return None;
            }
            let mut buf = vec![0u16; 1024];
            let get: unsafe extern "system" fn(*mut c_void, *mut u16, i32, *mut c_void, u32) -> i32 = std::mem::transmute(method(sl, 3));
            let hr = get(sl, buf.as_mut_ptr(), buf.len() as i32, std::ptr::null_mut(), 4);
            release(sl);
            let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            (hr >= 0 && n > 0).then(|| PathBuf::from(String::from_utf16_lossy(&buf[..n])))
        })();
        if init >= 0 {
            CoUninitialize();
        }
        res
    }
}

/// State of "Start with Windows" as the file system shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartupState {
    On,
    Off,
    /// The shortcut exists but points elsewhere (another copy of the exe) or cannot be read.
    Partial,
}

fn same_path(a: &Path, b: &Path) -> bool {
    a.as_os_str().to_string_lossy().eq_ignore_ascii_case(&b.as_os_str().to_string_lossy())
}

/// State of the shortcut `shortcut` for the exe `exe`.
pub fn startup_state_at(shortcut: &Path, exe: &Path) -> StartupState {
    if !shortcut.exists() {
        return StartupState::Off;
    }
    match read_target(shortcut) {
        Some(t) if same_path(&t, exe) => StartupState::On,
        _ => StartupState::Partial,
    }
}

pub fn startup_state(exe: &Path) -> StartupState {
    startup_shortcut().map(|s| startup_state_at(&s, exe)).unwrap_or(StartupState::Off)
}

/// Sets the shortcut `shortcut` to the chosen state, whatever the state was (a Partial shortcut is rewritten
/// to point at `exe` or deleted). The shortcut always holds the full path of the exe.
pub fn set_startup_at(shortcut: &Path, enable: bool, exe: &Path) -> Result<(), String> {
    if enable {
        let exe = std::path::absolute(exe).map_err(|e| e.to_string())?;
        if let Some(d) = shortcut.parent() {
            std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
        }
        create(shortcut, &exe, Some(&exe), CAPTION)?;
        match startup_state_at(shortcut, &exe) {
            StartupState::On => Ok(()),
            s => Err(format!("shortcut written but its state is {s:?}")),
        }
    } else if shortcut.exists() {
        std::fs::remove_file(shortcut).map_err(|e| e.to_string())
    } else {
        Ok(())
    }
}

/// Start with Windows: on creates `Startup\dimlark.lnk`, off deletes only that shortcut.
pub fn set_start_with_windows(enable: bool, exe: &Path) -> Result<(), String> {
    match startup_shortcut() {
        Some(s) => set_startup_at(&s, enable, exe),
        None => Err("APPDATA is not set".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcut_via_com() {
        let d = crate::config::test_dir("lnk");
        let shortcut = d.join("probe.lnk");
        let target = PathBuf::from(r"C:\Windows\System32\notepad.exe");
        create(&shortcut, &target, None, "dimlark: test").unwrap();
        let b = std::fs::read(&shortcut).unwrap();
        assert_eq!(&b[0..4], &[0x4C, 0, 0, 0], "shortcut header");
        assert!(same_path(&read_target(&shortcut).unwrap(), &target));
        if let Some(s) = startup_shortcut() {
            assert!(s.ends_with(r"Start Menu\Programs\Startup\dimlark.lnk"));
        }
    }

    /// On, break the shortcut, on, off: the switch always repairs to the chosen state and off removes the shortcut.
    #[test]
    fn start_with_windows_repairs_partial_state() {
        let d = crate::config::test_dir("startup");
        let lnk = d.join("Startup").join("dimlark.lnk");
        let exe = PathBuf::from(r"C:\Windows\System32\notepad.exe");
        assert_eq!(startup_state_at(&lnk, &exe), StartupState::Off);
        set_startup_at(&lnk, true, &exe).unwrap();
        assert_eq!(startup_state_at(&lnk, &exe), StartupState::On);
        // broken: points to another exe, then not a shortcut at all
        create(&lnk, Path::new(r"C:\Windows\System32\calc.exe"), None, "other").unwrap();
        assert_eq!(startup_state_at(&lnk, &exe), StartupState::Partial);
        std::fs::write(&lnk, b"not a shortcut").unwrap();
        assert_eq!(startup_state_at(&lnk, &exe), StartupState::Partial);
        set_startup_at(&lnk, true, &exe).unwrap();
        assert_eq!(startup_state_at(&lnk, &exe), StartupState::On);
        set_startup_at(&lnk, false, &exe).unwrap();
        assert!(!lnk.exists());
        assert_eq!(startup_state_at(&lnk, &exe), StartupState::Off);
        set_startup_at(&lnk, false, &exe).unwrap();
    }
}
