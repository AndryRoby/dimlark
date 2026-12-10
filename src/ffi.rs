// Win32 through FFI, only what the app needs (no crates). Struct sizes are for x64.
// Shared base of declarations for small native Windows tools.
#![allow(non_snake_case, non_camel_case_types, dead_code, clippy::upper_case_acronyms)]

use std::ffi::{c_void, OsStr};
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

pub type HANDLE = isize;
pub type BOOL = i32;
pub type HWND = isize;
pub type HINSTANCE = isize;
pub type HICON = isize;
pub type HMENU = isize;
pub type HDC = isize;
pub type HBITMAP = isize;
pub type HGDIOBJ = isize;
pub type HFONT = isize;
pub type HBRUSH = isize;
pub type HCURSOR = isize;
pub type HKEY = isize;
pub type WPARAM = usize;
pub type LPARAM = isize;
pub type LRESULT = isize;
pub type WNDPROC = Option<unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT>;

pub const INVALID_HANDLE_VALUE: HANDLE = -1;
pub const INVALID_FILE_ATTRIBUTES: u32 = 0xFFFF_FFFF;
pub const FILE_ATTRIBUTE_READONLY: u32 = 0x0001;
pub const FILE_ATTRIBUTE_HIDDEN: u32 = 0x0002;
pub const FILE_ATTRIBUTE_SYSTEM: u32 = 0x0004;
pub const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0010;
pub const FILE_ATTRIBUTE_ARCHIVE: u32 = 0x0020;
pub const FILE_ATTRIBUTE_NORMAL: u32 = 0x0080;
pub const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
pub const FILE_ATTRIBUTE_NOT_CONTENT_INDEXED: u32 = 0x2000;
pub const GENERIC_WRITE: u32 = 0x4000_0000;
pub const FILE_LIST_DIRECTORY: u32 = 0x0001;
pub const FILE_SHARE_READ: u32 = 0x1;
pub const FILE_SHARE_WRITE: u32 = 0x2;
pub const FILE_SHARE_DELETE: u32 = 0x4;
pub const OPEN_EXISTING: u32 = 3;
pub const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
pub const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
pub const FSCTL_SET_REPARSE_POINT: u32 = 0x0009_00A4;
pub const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
pub const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
pub const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
pub const ERROR_INVALID_PARAMETER: u32 = 87;
pub const ERROR_ALREADY_EXISTS: u32 = 183;
pub const ERROR_NOT_SUPPORTED: u32 = 50;
pub const THREAD_PRIORITY_BELOW_NORMAL: i32 = -1;

#[repr(C)]
pub struct PROCESSENTRY32W {
    pub dwSize: u32,
    pub cntUsage: u32,
    pub th32ProcessID: u32,
    pub th32DefaultHeapID: usize,
    pub th32ModuleID: u32,
    pub cntThreads: u32,
    pub th32ParentProcessID: u32,
    pub pcPriClassBase: i32,
    pub dwFlags: u32,
    pub szExeFile: [u16; 260],
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct SYSTEMTIME {
    pub wYear: u16,
    pub wMonth: u16,
    pub wDayOfWeek: u16,
    pub wDay: u16,
    pub wHour: u16,
    pub wMinute: u16,
    pub wSecond: u16,
    pub wMilliseconds: u16,
}

#[link(name = "kernel32")]
extern "system" {
    pub fn CreateFileW(p: *const u16, access: u32, sharing: u32, sa: *const c_void, disposition: u32, flags: u32, template: HANDLE) -> HANDLE;
    pub fn CloseHandle(h: HANDLE) -> BOOL;
    pub fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> HANDLE;
    pub fn Process32FirstW(h: HANDLE, pe: *mut PROCESSENTRY32W) -> BOOL;
    pub fn Process32NextW(h: HANDLE, pe: *mut PROCESSENTRY32W) -> BOOL;
    pub fn OpenProcess(access: u32, dedit: BOOL, pid: u32) -> HANDLE;
    pub fn QueryFullProcessImageNameW(h: HANDLE, flags: u32, buf: *mut u16, n: *mut u32) -> BOOL;
    pub fn GetLastError() -> u32;
    pub fn GetCurrentThread() -> HANDLE;
    pub fn SetThreadPriority(h: HANDLE, priority: i32) -> BOOL;
    pub fn GetModuleHandleW(name: *const u16) -> HINSTANCE;
    pub fn CreateMutexW(attr: *const c_void, owner: BOOL, name: *const u16) -> HANDLE;
    pub fn FileTimeToSystemTime(ft: *const u64, st: *mut SYSTEMTIME) -> BOOL;
    pub fn SystemTimeToTzSpecificLocalTime(tz: *const c_void, utc: *const SYSTEMTIME, local: *mut SYSTEMTIME) -> BOOL;
    pub fn GetLocalTime(st: *mut SYSTEMTIME);
    pub fn GetUserDefaultUILanguage() -> u16;
    pub fn AttachConsole(pid: u32) -> BOOL;
    pub fn GetVolumeInformationW(
        root: *const u16,
        name: *mut u16,
        n_name: u32,
        serial: *mut u32,
        max_len: *mut u32,
        flags: *mut u32,
        fs: *mut u16,
        n_fs: u32,
    ) -> BOOL;
}

/// Text for Win32: UTF-16 with a trailing zero.
pub fn w(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// Text (&str) for Win32: UTF-16 with a trailing zero.
pub fn ws(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Path for Win32 W functions; long absolute paths get the \\?\ prefix (otherwise they would fail above 260 characters).
pub fn wc(p: &Path) -> Vec<u16> {
    let txt = p.to_string_lossy();
    let with_drive = txt.len() > 2 && txt.as_bytes()[1] == b':';
    if with_drive && txt.chars().count() >= 240 {
        let mut v: Vec<u16> = r"\\?\".encode_utf16().collect();
        v.extend(p.as_os_str().encode_wide());
        v.push(0);
        v
    } else {
        w(p.as_os_str())
    }
}

/// Local time from Unix seconds (with winter and summer time from Windows).
pub fn local_time(unix: u64) -> SYSTEMTIME {
    let ft: u64 = unix * 10_000_000 + 116_444_736_000_000_000;
    let mut utc = SYSTEMTIME::default();
    let mut local = SYSTEMTIME::default();
    unsafe {
        if FileTimeToSystemTime(&ft, &mut utc) == 0 || SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) == 0 {
            return utc;
        }
    }
    local
}

/// Attaches output to the command line the windowed app was started from (for snapshot and icon switches).
pub fn parent_console() {
    // output redirected into a pipe (for example from Python) stays UTF-8; the parent console only when output is not
    if unsafe { GetStdHandle(STD_OUTPUT_HANDLE) } == 0 {
        unsafe { AttachConsole(u32::MAX) };
    }
}

pub const STD_OUTPUT_HANDLE: u32 = (-11i32) as u32;

#[link(name = "kernel32")]
extern "system" {
    pub fn GetStdHandle(n: u32) -> HANDLE;
    pub fn GetCurrentProcess() -> HANDLE;
    pub fn SetProcessWorkingSetSize(h: HANDLE, min: usize, max: usize) -> BOOL;
}

/// When idle, returns to the system the pages the process does not need right now (they load back from memory when the panel opens).
pub fn trim_memory() {
    unsafe { SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX) };
}

/// Lowers the priority of the current thread (disk reads must not slow down work on the PC).
pub fn lower_priority() {
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) };
}

/// Full exe paths of all running processes (lower case) that can be read.
pub fn running_processes() -> Vec<String> {
    let mut out = Vec::new();
    unsafe {
        let h = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if h == INVALID_HANDLE_VALUE {
            return out;
        }
        let mut pe: PROCESSENTRY32W = std::mem::zeroed();
        pe.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(h, &mut pe);
        while ok != 0 {
            let p = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pe.th32ProcessID);
            if p != 0 {
                let mut buf = vec![0u16; 32_768];
                let mut n = buf.len() as u32;
                if QueryFullProcessImageNameW(p, 0, buf.as_mut_ptr(), &mut n) != 0 {
                    out.push(String::from_utf16_lossy(&buf[..n as usize]).to_lowercase());
                }
                CloseHandle(p);
            }
            ok = Process32NextW(h, &mut pe);
        }
        CloseHandle(h);
    }
    out
}

// --- Window helpers ---

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct POINT {
    pub x: i32,
    pub y: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct RECT {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct SIZE {
    pub cx: i32,
    pub cy: i32,
}

#[repr(C)]
pub struct WNDCLASSEXW {
    pub cbSize: u32,
    pub style: u32,
    pub lpfnWndProc: WNDPROC,
    pub cbClsExtra: i32,
    pub cbWndExtra: i32,
    pub hInstance: HINSTANCE,
    pub hIcon: HICON,
    pub hCursor: HCURSOR,
    pub hbrBackground: HBRUSH,
    pub lpszMenuName: *const u16,
    pub lpszClassName: *const u16,
    pub hIconSm: HICON,
}

#[repr(C)]
pub struct MSG {
    pub hwnd: HWND,
    pub message: u32,
    pub wParam: WPARAM,
    pub lParam: LPARAM,
    pub time: u32,
    pub pt: POINT,
    pub lPrivate: u32,
}

#[repr(C)]
pub struct PAINTSTRUCT {
    pub hdc: HDC,
    pub fErase: BOOL,
    pub rcPaint: RECT,
    pub fRestore: BOOL,
    pub fIncUpdate: BOOL,
    pub rgbReserved: [u8; 32],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct BITMAPINFOHEADER {
    pub biSize: u32,
    pub biWidth: i32,
    pub biHeight: i32,
    pub biPlanes: u16,
    pub biBitCount: u16,
    pub biCompression: u32,
    pub biSizeImage: u32,
    pub biXPelsPerMeter: i32,
    pub biYPelsPerMeter: i32,
    pub biClrUsed: u32,
    pub biClrImportant: u32,
}

#[repr(C)]
pub struct BITMAPINFO {
    pub bmiHeader: BITMAPINFOHEADER,
    pub bmiColors: [u32; 1],
}

#[repr(C)]
pub struct ICONINFO {
    pub fIcon: BOOL,
    pub xHotspot: u32,
    pub yHotspot: u32,
    pub hbmMask: HBITMAP,
    pub hbmColor: HBITMAP,
}

#[repr(C)]
pub struct MINMAXINFO {
    pub ptReserved: POINT,
    pub ptMaxSize: POINT,
    pub ptMaxPosition: POINT,
    pub ptMinTrackSize: POINT,
    pub ptMaxTrackSize: POINT,
}

#[repr(C)]
pub struct TRACKMOUSEEVENT {
    pub cbSize: u32,
    pub dwFlags: u32,
    pub hwndTrack: HWND,
    pub dwHoverTime: u32,
}

pub const WM_CREATE: u32 = 0x0001;
pub const WM_DESTROY: u32 = 0x0002;
pub const WM_SIZE: u32 = 0x0005;
pub const WM_PAINT: u32 = 0x000F;
pub const WM_CLOSE: u32 = 0x0010;
pub const WM_ERASEBKGND: u32 = 0x0014;
pub const WM_SETTINGCHANGE: u32 = 0x001A;
pub const WM_SETCURSOR: u32 = 0x0020;
pub const WM_GETMINMAXINFO: u32 = 0x0024;
pub const WM_CONTEXTMENU: u32 = 0x007B;
pub const WM_KEYDOWN: u32 = 0x0100;
pub const WM_SYSKEYDOWN: u32 = 0x0104;
pub const WM_COMMAND: u32 = 0x0111;
pub const WM_TIMER: u32 = 0x0113;
pub const WM_MOUSEMOVE: u32 = 0x0200;
pub const WM_LBUTTONDOWN: u32 = 0x0201;
pub const WM_LBUTTONUP: u32 = 0x0202;
pub const WM_LBUTTONDBLCLK: u32 = 0x0203;
pub const WM_RBUTTONUP: u32 = 0x0205;
pub const WM_MOUSEWHEEL: u32 = 0x020A;
pub const WM_XBUTTONUP: u32 = 0x020C;
pub const WM_MOUSELEAVE: u32 = 0x02A3;
pub const WM_CAPTURECHANGED: u32 = 0x0215;
pub const WM_DPICHANGED: u32 = 0x02E0;
pub const WM_APP: u32 = 0x8000;
pub const TME_LEAVE: u32 = 0x0000_0002;
pub const XBUTTON1: u16 = 0x0001;
pub const MK_CONTROL: usize = 0x0008;

pub const VK_BACK: usize = 0x08;
pub const VK_TAB: usize = 0x09;
pub const VK_SPACE: usize = 0x20;
pub const VK_RETURN: usize = 0x0D;
pub const VK_ESCAPE: usize = 0x1B;
pub const VK_LEFT: usize = 0x25;
pub const VK_UP: usize = 0x26;
pub const VK_DOWN: usize = 0x28;
pub const VK_RIGHT: usize = 0x27;
pub const VK_PRIOR: usize = 0x21;
pub const VK_NEXT: usize = 0x22;
pub const VK_END: usize = 0x23;
pub const VK_HOME: usize = 0x24;
pub const VK_F5: usize = 0x74;
pub const VK_CONTROL: i32 = 0x11;

pub const WS_OVERLAPPEDWINDOW: u32 = 0x00CF_0000;
pub const WS_VISIBLE: u32 = 0x1000_0000;
pub const CW_USEDEFAULT: i32 = 0x8000_0000u32 as i32;
pub const CS_HREDRAW: u32 = 0x0002;
pub const CS_VREDRAW: u32 = 0x0001;
pub const CS_DBLCLKS: u32 = 0x0008;
pub const SW_SHOW: i32 = 5;
pub const SW_SHOWNOACTIVATE: i32 = 4;
pub const SW_SHOWNORMAL: i32 = 1;
pub const SW_RESTORE: i32 = 9;
pub const SWP_NOZORDER: u32 = 0x0004;
pub const SWP_NOACTIVATE: u32 = 0x0010;

pub const MF_STRING: u32 = 0x0000;
pub const MF_SEPARATOR: u32 = 0x0800;
pub const MF_GRAYED: u32 = 0x0001;
pub const TPM_RIGHTBUTTON: u32 = 0x0002;
pub const TPM_RETURNCMD: u32 = 0x0100;

pub const MB_OK: u32 = 0x0000;
pub const MB_OKCANCEL: u32 = 0x0001;
pub const MB_YESNO: u32 = 0x0004;
pub const MB_ICONERROR: u32 = 0x0010;
pub const MB_ICONQUESTION: u32 = 0x0020;
pub const MB_ICONWARNING: u32 = 0x0030;
pub const MB_ICONINFORMATION: u32 = 0x0040;
pub const MB_DEFBUTTON2: u32 = 0x0100;
pub const IDOK: i32 = 1;
pub const IDYES: i32 = 6;

pub const DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2: isize = -4;
pub const IDC_ARROW: usize = 32512;
pub const IDC_HAND: usize = 32649;
pub const IDC_SIZENS: usize = 32645;
pub const IDC_WAIT: usize = 32514;
pub const IDC_APPSTARTING: usize = 32650;

pub const SRCCOPY: u32 = 0x00CC_0020;
pub const DIB_RGB_COLORS: u32 = 0;
pub const BI_RGB: u32 = 0;
pub const TRANSPARENT: i32 = 1;
pub const DT_LEFT: u32 = 0x0000;
pub const DT_CENTER: u32 = 0x0001;
pub const DT_RIGHT: u32 = 0x0002;
pub const DT_VCENTER: u32 = 0x0004;
pub const DT_WORDBREAK: u32 = 0x0010;
pub const DT_SINGLELINE: u32 = 0x0020;
pub const DT_NOCLIP: u32 = 0x0100;
pub const DT_CALCRECT: u32 = 0x0400;
pub const DT_NOPREFIX: u32 = 0x0800;
pub const DT_END_ELLIPSIS: u32 = 0x8000;
pub const DT_PATH_ELLIPSIS: u32 = 0x4000;
pub const FW_NORMAL: i32 = 400;
pub const FW_SEMIBOLD: i32 = 600;
pub const FW_BOLD: i32 = 700;
pub const DEFAULT_CHARSET: u32 = 1;
pub const OUT_TT_PRECIS: u32 = 4;
pub const CLIP_DEFAULT_PRECIS: u32 = 0;
pub const ANTIALIASED_QUALITY: u32 = 4;
pub const CLEARTYPE_QUALITY: u32 = 5;
pub const DEFAULT_PITCH: u32 = 0;

pub const HKEY_CURRENT_USER: HKEY = 0x8000_0001u32 as i32 as isize;
pub const KEY_READ: u32 = 0x20019;
pub const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;

#[link(name = "user32")]
extern "system" {
    pub fn RegisterClassExW(c: *const WNDCLASSEXW) -> u16;
    pub fn CreateWindowExW(
        ex: u32,
        class: *const u16,
        name: *const u16,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: HWND,
        menu: HMENU,
        inst: HINSTANCE,
        param: *mut c_void,
    ) -> HWND;
    pub fn DefWindowProcW(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT;
    pub fn DestroyWindow(h: HWND) -> BOOL;
    pub fn GetMessageW(m: *mut MSG, h: HWND, a: u32, b: u32) -> BOOL;
    pub fn TranslateMessage(m: *const MSG) -> BOOL;
    pub fn DispatchMessageW(m: *const MSG) -> LRESULT;
    pub fn PostQuitMessage(code: i32);
    pub fn PostMessageW(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> BOOL;
    pub fn SetTimer(h: HWND, id: usize, ms: u32, f: *const c_void) -> usize;
    pub fn KillTimer(h: HWND, id: usize) -> BOOL;
    pub fn LoadCursorW(inst: HINSTANCE, name: *const u16) -> HCURSOR;
    pub fn SetCursor(c: HCURSOR) -> HCURSOR;
    pub fn CreateIconIndirect(i: *const ICONINFO) -> HICON;
    pub fn GetDpiForWindow(h: HWND) -> u32;
    pub fn GetDpiForSystem() -> u32;
    pub fn SetProcessDpiAwarenessContext(c: isize) -> BOOL;
    pub fn GetCursorPos(p: *mut POINT) -> BOOL;
    pub fn ScreenToClient(h: HWND, p: *mut POINT) -> BOOL;
    pub fn ClientToScreen(h: HWND, p: *mut POINT) -> BOOL;
    pub fn SetForegroundWindow(h: HWND) -> BOOL;
    pub fn CreatePopupMenu() -> HMENU;
    pub fn AppendMenuW(m: HMENU, flags: u32, id: usize, text: *const u16) -> BOOL;
    pub fn TrackPopupMenu(m: HMENU, flags: u32, x: i32, y: i32, r: i32, h: HWND, rc: *const RECT) -> BOOL;
    pub fn DestroyMenu(m: HMENU) -> BOOL;
    pub fn ShowWindow(h: HWND, cmd: i32) -> BOOL;
    pub fn UpdateWindow(h: HWND) -> BOOL;
    pub fn SetWindowPos(h: HWND, after: HWND, x: i32, y: i32, cx: i32, cy: i32, flags: u32) -> BOOL;
    pub fn InvalidateRect(h: HWND, r: *const RECT, erase: BOOL) -> BOOL;
    pub fn BeginPaint(h: HWND, p: *mut PAINTSTRUCT) -> HDC;
    pub fn EndPaint(h: HWND, p: *const PAINTSTRUCT) -> BOOL;
    pub fn DrawTextW(dc: HDC, t: *const u16, n: i32, r: *mut RECT, f: u32) -> i32;
    pub fn GetClientRect(h: HWND, r: *mut RECT) -> BOOL;
    pub fn FindWindowW(class: *const u16, name: *const u16) -> HWND;
    pub fn MessageBoxW(h: HWND, text: *const u16, title: *const u16, typ: u32) -> i32;
    pub fn TrackMouseEvent(t: *mut TRACKMOUSEEVENT) -> BOOL;
    pub fn SetWindowTextW(h: HWND, t: *const u16) -> BOOL;
    pub fn GetKeyState(k: i32) -> i16;
    pub fn GetDoubleClickTime() -> u32;
    pub fn IsIconic(h: HWND) -> BOOL;
    pub fn SetCapture(h: HWND) -> HWND;
    pub fn ReleaseCapture() -> BOOL;
}

#[link(name = "gdi32")]
extern "system" {
    pub fn CreateCompatibleDC(dc: HDC) -> HDC;
    pub fn CreateDIBSection(dc: HDC, bi: *const BITMAPINFO, usage: u32, bits: *mut *mut c_void, sec: HANDLE, off: u32) -> HBITMAP;
    pub fn CreateBitmap(w: i32, h: i32, planes: u32, bpp: u32, bits: *const c_void) -> HBITMAP;
    pub fn BitBlt(dst: HDC, x: i32, y: i32, cx: i32, cy: i32, src: HDC, x1: i32, y1: i32, rop: u32) -> BOOL;
    pub fn SelectObject(dc: HDC, o: HGDIOBJ) -> HGDIOBJ;
    pub fn DeleteObject(o: HGDIOBJ) -> BOOL;
    pub fn DeleteDC(dc: HDC) -> BOOL;
    pub fn CreateFontW(
        h: i32,
        w: i32,
        esc: i32,
        orient: i32,
        weight: i32,
        italic: u32,
        underline: u32,
        strike: u32,
        charset: u32,
        outprec: u32,
        clipprec: u32,
        quality: u32,
        pitch: u32,
        face: *const u16,
    ) -> HFONT;
    pub fn SetBkMode(dc: HDC, mode: i32) -> i32;
    pub fn SetTextColor(dc: HDC, c: u32) -> u32;
    pub fn GetTextExtentPoint32W(dc: HDC, t: *const u16, n: i32, s: *mut SIZE) -> BOOL;
    pub fn GdiFlush() -> BOOL;
    pub fn IntersectClipRect(dc: HDC, l: i32, t: i32, r: i32, b: i32) -> i32;
    pub fn SelectClipRgn(dc: HDC, rgn: isize) -> i32;
}

pub const MF_CHECKED: u32 = 0x0008;

#[link(name = "advapi32")]
extern "system" {
    pub fn RegOpenKeyExW(k: HKEY, sub: *const u16, opt: u32, sam: u32, out: *mut HKEY) -> i32;
    pub fn RegQueryValueExW(k: HKEY, name: *const u16, res: *mut u32, typ: *mut u32, data: *mut u8, n: *mut u32) -> i32;
    pub fn RegCloseKey(k: HKEY) -> i32;
    pub fn RegSetValueExW(k: HKEY, name: *const u16, res: u32, typ: u32, data: *const u8, n: u32) -> i32;
    pub fn RegNotifyChangeKeyValue(k: HKEY, subtree: BOOL, filter: u32, event: HANDLE, asynchronous: BOOL) -> i32;
}

pub const KEY_SET_VALUE: u32 = 0x0002;
pub const KEY_NOTIFY: u32 = 0x0010;
pub const REG_BINARY: u32 = 3;
pub const REG_NOTIFY_CHANGE_LAST_SET: u32 = 0x0000_0004;

#[link(name = "dwmapi")]
extern "system" {
    pub fn DwmSetWindowAttribute(h: HWND, attr: u32, v: *const c_void, n: u32) -> i32;
}

/// COLORREF from #RRGGBB.
pub const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
}

/// DWORD from the HKCU registry, if it exists.
pub fn reg_dword(key: &str, value: &str) -> Option<u32> {
    unsafe {
        let mut k: HKEY = 0;
        if RegOpenKeyExW(HKEY_CURRENT_USER, ws(key).as_ptr(), 0, KEY_READ, &mut k) != 0 {
            return None;
        }
        let mut v = 0u32;
        let mut n = 4u32;
        let mut typ = 0u32;
        let r = RegQueryValueExW(k, ws(value).as_ptr(), std::ptr::null_mut(), &mut typ, &mut v as *mut u32 as *mut u8, &mut n);
        RegCloseKey(k);
        (r == 0 && typ == 4).then_some(v)
    }
}

/// Light app theme in Windows (light by default when it cannot be read).
pub fn light_theme() -> bool {
    reg_dword(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize", "AppsUseLightTheme").is_none_or(|v| v != 0)
}

/// Windows accent colour (COLORREF), if set.
pub fn highlight_color() -> Option<u32> {
    // AccentColor is ABGR, so the lower three bytes are directly a COLORREF (R in the lowest).
    reg_dword(r"Software\Microsoft\Windows\DWM", "AccentColor").map(|v| v & 0x00FF_FFFF)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn struct_sizes() {
        assert_eq!(std::mem::size_of::<PROCESSENTRY32W>(), 568);
        assert_eq!(std::mem::size_of::<SYSTEMTIME>(), 16);
        assert_eq!(std::mem::size_of::<MSG>(), 48);
        assert_eq!(std::mem::size_of::<WNDCLASSEXW>(), 80);
        assert_eq!(std::mem::size_of::<PAINTSTRUCT>(), 72);
    }

    #[test]
    fn long_path_gets_prefix() {
        let long = format!(r"C:\{}", "a".repeat(300));
        let v = wc(Path::new(&long));
        assert_eq!(String::from_utf16_lossy(&v[..4]), r"\\?\");
        let short_path = wc(Path::new(r"C:\Temp"));
        assert_eq!(String::from_utf16_lossy(&short_path[..7]), r"C:\Temp");
    }

    #[test]
    fn local_time_in_winter_one_hour_more() {
        // 7. 12. 2026 12:00 UTC is 13:00 in Central Europe (winter time), if the PC is in that time zone
        let st = local_time(1_796_644_800);
        assert_eq!((st.wYear, st.wMonth, st.wDay), (2026, 12, 7));
        assert!(st.wHour == 12 || st.wHour == 13, "hour {}", st.wHour);
    }
}

// --- Notification area icon with a balloon, window snapshot via PrintWindow ---

#[repr(C)]
pub struct NOTIFYICONDATAW {
    pub cbSize: u32,
    pub hWnd: HWND,
    pub uID: u32,
    pub uFlags: u32,
    pub uCallbackMessage: u32,
    pub hIcon: HICON,
    pub szTip: [u16; 128],
    pub dwState: u32,
    pub dwStateMask: u32,
    pub szInfo: [u16; 256],
    pub uTimeoutOrVersion: u32,
    pub szInfoTitle: [u16; 64],
    pub dwInfoFlags: u32,
    pub guidItem: [u32; 4],
    pub hBalloonIcon: HICON,
}

pub const NIM_ADD: u32 = 0;
pub const NIM_MODIFY: u32 = 1;
pub const NIM_DELETE: u32 = 2;
pub const NIF_MESSAGE: u32 = 0x1;
pub const NIF_ICON: u32 = 0x2;
pub const NIF_TIP: u32 = 0x4;
pub const NIF_INFO: u32 = 0x10;
pub const NIIF_INFO: u32 = 0x1;
pub const NIN_BALLOONUSERCLICK: u32 = 0x405;
pub const WM_LBUTTONUP_TRAY: u32 = 0x0202;
pub const WM_PRINTCLIENT: u32 = 0x0318;
pub const PW_RENDERFULLCONTENT: u32 = 2;
pub const SW_HIDE: i32 = 0;

#[link(name = "shell32")]
extern "system" {
    pub fn Shell_NotifyIconW(msg: u32, d: *mut NOTIFYICONDATAW) -> BOOL;
}

#[link(name = "user32")]
extern "system" {
    pub fn PrintWindow(h: HWND, dc: HDC, f: u32) -> BOOL;
    pub fn GetWindowRect(h: HWND, r: *mut RECT) -> BOOL;
}

/// Copies text into a fixed UTF-16 array (cropped, zero terminated).
pub fn to_array<const N: usize>(t: &str) -> [u16; N] {
    let mut p = [0u16; N];
    for (i, c) in t.encode_utf16().take(N - 1).enumerate() {
        p[i] = c;
    }
    p
}

// --- Monitors and DDC/CI, hotkeys, mouse hook, popup windows, COM shortcut ---

pub type HMONITOR = isize;
pub type HHOOK = isize;
pub type MONITORENUMPROC = Option<unsafe extern "system" fn(HMONITOR, HDC, *mut RECT, LPARAM) -> BOOL>;
pub type HOOKPROC = Option<unsafe extern "system" fn(i32, WPARAM, LPARAM) -> LRESULT>;

#[repr(C)]
pub struct PHYSICAL_MONITOR {
    pub hPhysicalMonitor: HANDLE,
    pub szPhysicalMonitorDescription: [u16; 128],
}

#[repr(C)]
pub struct MONITORINFOEXW {
    pub cbSize: u32,
    pub rcMonitor: RECT,
    pub rcWork: RECT,
    pub dwFlags: u32,
    pub szDevice: [u16; 32],
}

#[repr(C)]
pub struct DISPLAY_DEVICEW {
    pub cb: u32,
    pub DeviceName: [u16; 32],
    pub DeviceString: [u16; 128],
    pub StateFlags: u32,
    pub DeviceID: [u16; 128],
    pub DeviceKey: [u16; 128],
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct GUID {
    pub d1: u32,
    pub d2: u16,
    pub d3: u16,
    pub d4: [u8; 8],
}

#[repr(C)]
pub struct NOTIFYICONIDENTIFIER {
    pub cbSize: u32,
    pub hWnd: HWND,
    pub uID: u32,
    pub guidItem: GUID,
}

#[repr(C)]
pub struct MSLLHOOKSTRUCT {
    pub pt: POINT,
    pub mouseData: u32,
    pub flags: u32,
    pub time: u32,
    pub dwExtraInfo: usize,
}

pub const EDD_GET_DEVICE_INTERFACE_NAME: u32 = 1;
pub const HKEY_LOCAL_MACHINE: HKEY = 0x8000_0002u32 as i32 as isize;
pub const MONITOR_DEFAULTTONEAREST: u32 = 2;
pub const MONITOR_DEFAULTTOPRIMARY: u32 = 1;
pub const SM_CXSCREEN: i32 = 0;
pub const SM_CYSCREEN: i32 = 1;
pub const MDT_EFFECTIVE_DPI: u32 = 0;
pub const WM_ACTIVATE: u32 = 0x0006;
pub const WM_KILLFOCUS: u32 = 0x0008;
pub const WM_QUERYENDSESSION: u32 = 0x0011;
pub const WM_ENDSESSION: u32 = 0x0016;
pub const WM_MOUSEACTIVATE: u32 = 0x0021;
pub const WM_DISPLAYCHANGE: u32 = 0x007E;
pub const WM_NCHITTEST: u32 = 0x0084;
pub const WM_KEYUP: u32 = 0x0101;
pub const WM_CHAR: u32 = 0x0102;
pub const WM_SYSKEYUP: u32 = 0x0105;
pub const WM_SYSCHAR: u32 = 0x0106;
pub const WM_SYSCOMMAND: u32 = 0x0112;
pub const WM_MOUSEHWHEEL: u32 = 0x020E;
pub const WM_POWERBROADCAST: u32 = 0x0218;
pub const WM_HOTKEY: u32 = 0x0312;
pub const WM_NULL: u32 = 0x0000;
pub const WM_RBUTTONDOWN: u32 = 0x0204;
pub const PBT_APMRESUMESUSPEND: usize = 0x7;
pub const PBT_APMRESUMEAUTOMATIC: usize = 0x12;
pub const WA_INACTIVE: usize = 0;
pub const MA_NOACTIVATE: isize = 3;
pub const WH_MOUSE_LL: i32 = 14;
pub const WS_POPUP: u32 = 0x8000_0000;
pub const WS_CAPTION: u32 = 0x00C0_0000;
pub const WS_SYSMENU: u32 = 0x0008_0000;
pub const WS_MINIMIZEBOX: u32 = 0x0002_0000;
pub const WS_EX_TOPMOST: u32 = 0x0000_0008;
pub const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
pub const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
pub const HWND_TOPMOST: HWND = -1;
pub const SWP_NOSIZE: u32 = 0x0001;
pub const SWP_NOMOVE: u32 = 0x0002;
pub const SWP_SHOWWINDOW: u32 = 0x0040;
pub const TPM_BOTTOMALIGN: u32 = 0x0020;
pub const TPM_RIGHTALIGN: u32 = 0x0008;
pub const TPM_NONOTIFY: u32 = 0x0080;
pub const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
pub const DWMWA_BORDER_COLOR: u32 = 34;
pub const DWMWCP_ROUND: u32 = 2;
pub const VK_SHIFT: i32 = 0x10;
pub const VK_MENU: i32 = 0x12;
pub const VK_LWIN: i32 = 0x5B;
pub const VK_RWIN: i32 = 0x5C;
pub const COINIT_APARTMENTTHREADED: u32 = 0x2;
pub const CLSCTX_INPROC_SERVER: u32 = 0x1;

#[link(name = "dxva2")]
extern "system" {
    pub fn GetNumberOfPhysicalMonitorsFromHMONITOR(h: HMONITOR, n: *mut u32) -> BOOL;
    pub fn GetPhysicalMonitorsFromHMONITOR(h: HMONITOR, n: u32, array: *mut PHYSICAL_MONITOR) -> BOOL;
    pub fn DestroyPhysicalMonitors(n: u32, array: *const PHYSICAL_MONITOR) -> BOOL;
    pub fn GetMonitorBrightness(h: HANDLE, min: *mut u32, cur: *mut u32, max: *mut u32) -> BOOL;
    pub fn SetMonitorBrightness(h: HANDLE, v: u32) -> BOOL;
}

#[link(name = "user32")]
extern "system" {
    pub fn EnumDisplayMonitors(dc: HDC, clip: *const RECT, f: MONITORENUMPROC, lp: LPARAM) -> BOOL;
    pub fn GetMonitorInfoW(h: HMONITOR, mi: *mut MONITORINFOEXW) -> BOOL;
    pub fn EnumDisplayDevicesW(device: *const u16, i: u32, dd: *mut DISPLAY_DEVICEW, f: u32) -> BOOL;
    pub fn MonitorFromPoint(p: POINT, f: u32) -> HMONITOR;
    pub fn MonitorFromWindow(h: HWND, f: u32) -> HMONITOR;
    pub fn GetSystemMetrics(i: i32) -> i32;
    pub fn RegisterHotKey(h: HWND, id: i32, mods: u32, vk: u32) -> BOOL;
    pub fn UnregisterHotKey(h: HWND, id: i32) -> BOOL;
    pub fn SetWindowsHookExW(id: i32, f: HOOKPROC, module: HINSTANCE, thread: u32) -> HHOOK;
    pub fn UnhookWindowsHookEx(h: HHOOK) -> BOOL;
    pub fn CallNextHookEx(h: HHOOK, code: i32, w: WPARAM, l: LPARAM) -> LRESULT;
    pub fn RegisterWindowMessageW(t: *const u16) -> u32;
    pub fn GetWindowThreadProcessId(h: HWND, pid: *mut u32) -> u32;
    pub fn AllowSetForegroundWindow(pid: u32) -> BOOL;
    pub fn AdjustWindowRectExForDpi(r: *mut RECT, style: u32, menu: BOOL, ex: u32, dpi: u32) -> BOOL;
    pub fn IsWindowVisible(h: HWND) -> BOOL;
    pub fn IsWindow(h: HWND) -> BOOL;
    pub fn SetFocus(h: HWND) -> HWND;
}

#[link(name = "shell32")]
extern "system" {
    pub fn Shell_NotifyIconGetRect(id: *const NOTIFYICONIDENTIFIER, r: *mut RECT) -> i32;
    pub fn ShellExecuteW(h: HWND, op: *const u16, file: *const u16, params: *const u16, dir: *const u16, show: i32) -> isize;
}

#[link(name = "shcore")]
extern "system" {
    pub fn GetDpiForMonitor(h: HMONITOR, typ: u32, x: *mut u32, y: *mut u32) -> i32;
}

#[link(name = "ole32")]
extern "system" {
    pub fn CoInitializeEx(r: *mut c_void, f: u32) -> i32;
    pub fn CoUninitialize();
    pub fn CoCreateInstance(clsid: *const GUID, outer: *mut c_void, ctx: u32, iid: *const GUID, out: *mut *mut c_void) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    pub fn GetCurrentProcessId() -> u32;
    pub fn GetTickCount64() -> u64;
}

/// Binary registry value (for example EDID).
pub fn reg_binary(root: HKEY, key: &str, value: &str) -> Option<Vec<u8>> {
    unsafe {
        let mut k: HKEY = 0;
        if RegOpenKeyExW(root, ws(key).as_ptr(), 0, KEY_READ, &mut k) != 0 {
            return None;
        }
        let name = ws(value);
        let mut n = 0u32;
        let mut typ = 0u32;
        let mut out = None;
        if RegQueryValueExW(k, name.as_ptr(), std::ptr::null_mut(), &mut typ, std::ptr::null_mut(), &mut n) == 0 && n > 0 && n < 65_536 {
            let mut b = vec![0u8; n as usize];
            if RegQueryValueExW(k, name.as_ptr(), std::ptr::null_mut(), &mut typ, b.as_mut_ptr(), &mut n) == 0 {
                b.truncate(n as usize);
                out = Some(b);
            }
        }
        RegCloseKey(k);
        out
    }
}

/// Light Windows taskbar (the tray icon should be dark), dark by default.
pub fn light_taskbar() -> bool {
    reg_dword(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize", "SystemUsesLightTheme").is_some_and(|v| v != 0)
}

/// Scale (DPI / 96) of a monitor.
pub fn monitor_scale(h: HMONITOR) -> f32 {
    let (mut x, mut y) = (0u32, 0u32);
    let r = unsafe { GetDpiForMonitor(h, MDT_EFFECTIVE_DPI, &mut x, &mut y) };
    if r != 0 || x == 0 {
        return unsafe { GetDpiForSystem() }.max(96) as f32 / 96.0;
    }
    x as f32 / 96.0
}

/// Full area and work area (without the taskbar) of a monitor.
pub fn monitor_work_area(h: HMONITOR) -> Option<(RECT, RECT)> {
    unsafe {
        let mut mi: MONITORINFOEXW = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        (GetMonitorInfoW(h, &mut mi) != 0).then_some((mi.rcMonitor, mi.rcWork))
    }
}

#[cfg(test)]
mod tests_brightness {
    use super::*;

    #[test]
    fn struct_sizes_brightness() {
        assert_eq!(std::mem::size_of::<PHYSICAL_MONITOR>(), 264);
        assert_eq!(std::mem::size_of::<MONITORINFOEXW>(), 104);
        assert_eq!(std::mem::size_of::<DISPLAY_DEVICEW>(), 840);
        assert_eq!(std::mem::size_of::<NOTIFYICONIDENTIFIER>(), 40);
        assert_eq!(std::mem::size_of::<MSLLHOOKSTRUCT>(), 32);
        assert_eq!(std::mem::size_of::<NOTIFYICONDATAW>(), 976);
    }
}
