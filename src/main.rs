// dimlark: monitor brightness over DDC/CI from a tray icon.
// A tiny native Windows app without crates.
#![windows_subsystem = "windows"]

use dimlark::{config, demo, draw, ffi, i18n, monitors, night_light, window};
use std::path::PathBuf;

const HELP: &str = "dimlark: brightness of all your monitors over DDC/CI, with a night light.

usage: dimlark [--config <file.json>]      tray icon (single instance; a second start opens the panel)
       dimlark --list-monitors              prints the brightness of all monitors (reads DDC/CI, writes nothing)
       dimlark --probe-write                main monitor 2 % brightness and right back (DDC/CI write probe)
       dimlark --list-layout                prints the monitor rectangles Windows reports (no DDC/CI)
       dimlark --list-colors                colour ramp of every monitor, whether it is linear (read only)
       dimlark --reset-colors               colours of all monitors back to normal (linear ramp) and exit
       dimlark --probe-temperature 5000     night light 5000 K for 1 s on all monitors, then back
       dimlark --probe-magnifier 5000       the same with the Windows Magnifier colour filter
       dimlark --demo [--tray] [--lang en|sk] [--light|--dark] [--night]
                                            made-up monitors, panel always open; no DDC/CI, no colour changes,
                                            no hotkeys, no settings files (screenshots, memory and CPU measurement)
       dimlark --snapshot <file.bmp> [--scene panel|settings|osd] [--light|--dark] [--scale 2] [--night]
                                            picture of a demo window, then exit
         demo and snapshot also take [--lang en|sk] [--demo-frame 0-15] [--demo-time HH:MM] [--demo-monitors 2|3|4]
         [--real-layout]                    the monitor layout of this PC (read only) with made-up brightness
         --demo-frame 7.5                   a fraction blends frames 7 and 8 (brightness and temperature move smoothly)
       dimlark --check-config <file.json> [--check-monitors <monitors.json>]
                                            prints the loaded settings, bad items and the morning levels per monitor
       dimlark --write-icon <file.ico>      writes the app icon
       dimlark --shortcut <file.lnk>        shortcut to this exe
       dimlark --version | --help";

/// Switches with a value and without one; anything else is refused (an unknown switch must not start the tray app).
const WITH_VALUE: [&str; 14] = [
    "--shortcut",
    "--lang",
    "--demo-frame",
    "--demo-time",
    "--demo-monitors",
    "--config",
    "--probe-temperature",
    "--probe-magnifier",
    "--snapshot",
    "--scene",
    "--scale",
    "--check-config",
    "--check-monitors",
    "--write-icon",
];
const WITHOUT_VALUE: [&str; 14] = [
    "--list-monitors",
    "--list-layout",
    "--real-layout",
    "--probe-write",
    "--list-colors",
    "--reset-colors",
    "--demo",
    "--tray",
    "--light",
    "--dark",
    "--night",
    "--version",
    "--help",
    "-h",
];

fn arg_value(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

/// First switch that is unknown or misses its value.
fn bad_switch(args: &[String]) -> Option<String> {
    let mut i = 1;
    while i < args.len() {
        let a = args[i].as_str();
        if WITH_VALUE.contains(&a) {
            if i + 1 >= args.len() || args[i + 1].starts_with("--") {
                return Some(format!("{a} needs a value"));
            }
            i += 2;
        } else if WITHOUT_VALUE.contains(&a) {
            i += 1;
        } else {
            return Some(format!("unknown switch {a}"));
        }
    }
    None
}

/// Switches that read or write real monitors (DDC/CI or the colour ramp).
const LIVE: [&str; 6] = ["--list-monitors", "--list-colors", "--reset-colors", "--probe-write", "--probe-temperature", "--probe-magnifier"];

/// `--demo` and `--snapshot` promise no DDC/CI and no colour changes, so they refuse every live switch.
fn live_with_demo(args: &[String]) -> Option<String> {
    let demo = args.iter().any(|a| a == "--demo" || a == "--snapshot");
    let live = LIVE.iter().find(|s| args.iter().any(|a| a == **s))?;
    demo.then(|| format!("{live} cannot be combined with --demo or --snapshot"))
}

/// `--demo-frame`, `--demo-time` and `--demo-monitors`.
fn demo_options(args: &[String]) -> Result<demo::Demo, String> {
    let mut d = demo::Demo::default();
    if let Some(v) = arg_value(args, "--demo-frame") {
        let last = demo::LAST_FRAME as f32;
        d.frame = Some(v.parse::<f32>().ok().filter(|k| (0.0..=last).contains(k)).ok_or(format!("--demo-frame {v}: use 0 to {}, e.g. 7.5", demo::LAST_FRAME))?);
    }
    if let Some(v) = arg_value(args, "--demo-time") {
        d.time_min = demo::parse_time(&v).ok_or(format!("--demo-time {v}: use HH:MM"))?;
    }
    if let Some(v) = arg_value(args, "--demo-monitors") {
        d.monitors = v.parse::<usize>().ok().filter(|n| (2..=4).contains(n)).ok_or(format!("--demo-monitors {v}: use 2, 3 or 4"))?;
    }
    d.real_layout = args.iter().any(|a| a == "--real-layout");
    Ok(d)
}

fn fail(text: &str) -> ! {
    eprintln!("{text}");
    std::process::exit(2);
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let has = |m: &str| args.iter().any(|a| a == m);
    if let Some(e) = bad_switch(&args).or_else(|| live_with_demo(&args)) {
        ffi::parent_console();
        fail(&format!("dimlark: {e}\n\n{HELP}"));
    }
    if has("--help") || has("-h") {
        ffi::parent_console();
        println!("{HELP}");
        return;
    }
    if has("--version") {
        ffi::parent_console();
        println!("dimlark {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    if let Some(path) = arg_value(&args, "--check-config") {
        // reads the config (and the monitors file), writes nothing, no window, no DDC/CI
        ffi::parent_console();
        let monitors = match arg_value(&args, "--check-monitors").map(std::fs::read_to_string) {
            Some(Ok(t)) => Some(t),
            Some(Err(e)) => fail(&format!("monitors file cannot be read: {e}")),
            None => None,
        };
        let (lines, ok) = config::check_report(std::path::Path::new(&path), monitors.as_deref());
        for l in lines {
            println!("{l}");
        }
        std::process::exit(if ok { 0 } else { 1 });
    }
    if let Some(output) = arg_value(&args, "--write-icon") {
        ffi::parent_console();
        match std::fs::write(&output, draw::ico_file(&[16, 20, 24, 32, 40, 48, 64, 256])) {
            Ok(()) => println!("Icon {output}"),
            Err(e) => fail(&format!("cannot write the icon: {e}")),
        }
        return;
    }
    if let Some(shortcut) = arg_value(&args, "--shortcut") {
        // shortcut to this exe (full path, icon from the exe)
        ffi::parent_console();
        let exe = std::env::current_exe().unwrap_or_default();
        match dimlark::shortcut::create(std::path::Path::new(&shortcut), &exe, Some(&exe), dimlark::shortcut::CAPTION) {
            Ok(()) => println!("Shortcut {shortcut} to {}", exe.display()),
            Err(e) => fail(&format!("cannot create the shortcut {shortcut}: {e}")),
        }
        return;
    }
    if has("--list-monitors") {
        ffi::parent_console();
        for r in monitors::print_brightness() {
            println!("{r}");
        }
        return;
    }
    if has("--list-layout") {
        // only EnumDisplayMonitors and GetMonitorInfoW: the rectangles of the layout icons, no DDC/CI
        // per-monitor DPI aware like the window, so the rectangles are physical pixels, not scaled by Windows
        ffi::parent_console();
        unsafe { ffi::SetProcessDpiAwarenessContext(ffi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        for r in monitors::print_layouts() {
            println!("{r}");
        }
        return;
    }
    if has("--list-colors") {
        // night light: current colour ramp of every monitor (read only, changes nothing)
        ffi::parent_console();
        for r in night_light::print_colors() {
            println!("{r}");
        }
        return;
    }
    if has("--reset-colors") {
        // colours of all monitors back to normal (linear ramp) and exit
        ffi::parent_console();
        for r in night_light::restore_everywhere() {
            println!("{r}");
        }
        return;
    }
    if let Some(k) = arg_value(&args, "--probe-temperature") {
        // short live probe: temperature on all monitors, 1 s, back to normal, whether Windows accepted the ramp
        ffi::parent_console();
        let Ok(k) = k.parse::<i32>() else { fail("--probe-temperature needs a number in K (2700 to 6500)") };
        for r in night_light::probe_temperature(k) {
            println!("{r}");
        }
        return;
    }
    if let Some(k) = arg_value(&args, "--probe-magnifier") {
        // short live probe of the fallback: Windows Magnifier filter for 1 s and back
        ffi::parent_console();
        let Ok(k) = k.parse::<i32>() else { fail("--probe-magnifier needs a number in K (2700 to 6500)") };
        for r in night_light::probe_magnifier(k) {
            println!("{r}");
        }
        return;
    }
    if has("--probe-write") {
        ffi::parent_console();
        match monitors::probe_write() {
            Ok(t) => println!("{t}"),
            Err(t) => {
                println!("{t}");
                std::process::exit(1);
            }
        }
        return;
    }
    let dark = if has("--dark") {
        Some(true)
    } else if has("--light") {
        Some(false)
    } else {
        None
    };
    let scale = arg_value(&args, "--scale").and_then(|v| v.parse::<f32>().ok());
    let lang = match arg_value(&args, "--lang").as_deref() {
        None => None,
        Some("en") => Some(i18n::Lang::En),
        Some("sk") => Some(i18n::Lang::Sk),
        Some(l) => fail(&format!("dimlark: --lang {l}: use en or sk")),
    };
    let snapshot_path = arg_value(&args, "--snapshot");
    let is_demo = snapshot_path.is_some() || has("--demo");
    if is_demo {
        match demo_options(&args) {
            Ok(d) => demo::start(d),
            Err(e) => fail(&format!("dimlark: {e}")),
        }
    } else if let Some(s) = ["--tray", "--lang", "--demo-frame", "--demo-time", "--demo-monitors", "--scene", "--real-layout"].iter().find(|s| has(s)) {
        fail(&format!("dimlark: {s} only works with --demo or --snapshot"));
    }
    let mode = if let Some(c) = snapshot_path {
        ffi::parent_console();
        let scene = match arg_value(&args, "--scene").as_deref() {
            None | Some("panel") => window::Scene::Panel,
            Some("settings") => window::Scene::Settings,
            Some("osd") => window::Scene::Osd,
            Some(s) => fail(&format!("dimlark: --scene {s}: use panel, settings or osd")),
        };
        // the last frame of the animation is the settings window
        let scene = if demo::get().frame.is_some_and(|k| demo::frame(k).settings) { window::Scene::Settings } else { scene };
        window::Mode::Snapshot { path: PathBuf::from(c), scene }
    } else if is_demo {
        window::Mode::Demo
    } else {
        // single instance: a second start only opens the panel of the first one
        let m = unsafe { ffi::CreateMutexW(std::ptr::null(), 0, ffi::ws("Local\\dimlark").as_ptr()) };
        if m != 0 && unsafe { ffi::GetLastError() } == ffi::ERROR_ALREADY_EXISTS {
            window::show_running();
            return;
        }
        window::Mode::Normal
    };
    let snapshot = matches!(mode, window::Mode::Snapshot { .. });
    let v = window::Options {
        mode,
        dark,
        scale: scale.or(snapshot.then_some(2.0)),
        night: has("--night"),
        config: arg_value(&args, "--config").map(PathBuf::from),
        lang,
        tray: has("--tray"),
    };
    std::process::exit(window::run(v));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(v: &[&str]) -> Vec<String> {
        std::iter::once("dimlark").chain(v.iter().copied()).map(String::from).collect()
    }

    /// An unknown switch must not start the tray app (which would read DDC/CI); a switch without its value neither.
    #[test]
    fn unknown_switch_is_refused() {
        assert_eq!(bad_switch(&a(&[])), None);
        assert_eq!(bad_switch(&a(&["--config", "x.json"])), None);
        assert_eq!(bad_switch(&a(&["--snapshot", "a.bmp", "--scene", "settings", "--dark", "--scale", "2", "--night"])), None);
        assert_eq!(bad_switch(&a(&["--check-config", "c.json", "--check-monitors", "m.json"])), None);
        assert!(bad_switch(&a(&[concat!("--sn", "imka"), "a.bmp"])).is_some(), "old switches are gone");
        assert!(bad_switch(&a(&["--bez-ddc"])).is_some());
        assert!(bad_switch(&a(&["--no-ddc"])).is_some(), "the temporary switch is gone, --demo replaces it");
        assert_eq!(bad_switch(&a(&["--demo", "--tray", "--lang", "sk", "--demo-frame", "5", "--demo-time", "19:45", "--demo-monitors", "4"])), None);
        assert!(bad_switch(&a(&["--demo-frame"])).is_some());
        assert!(bad_switch(&a(&["--config"])).is_some());
        assert!(bad_switch(&a(&["x.json"])).is_some());
        assert!(bad_switch(&a(&["--snapshot", "--demo"])).is_some(), "a switch is not a value");
        assert!(bad_switch(&a(&["--config", "--list-monitors"])).is_some(), "a switch is not a value");
    }

    /// `--demo` and `--snapshot` never reach DDC/CI or the colour ramp, whatever else is on the command line.
    #[test]
    fn demo_refuses_live_switches() {
        for live in LIVE {
            let mut v = vec![live];
            if WITH_VALUE.contains(&live) {
                v.push("5000");
            }
            assert_eq!(live_with_demo(&a(&v)), None, "{live} alone is allowed");
            for demo in [vec!["--demo"], vec!["--snapshot", "a.bmp"]] {
                let mut both = demo.clone();
                both.extend(&v);
                assert!(bad_switch(&a(&both)).is_none(), "{both:?}");
                assert!(live_with_demo(&a(&both)).is_some(), "{both:?} must be refused");
                let mut reversed = v.clone();
                reversed.extend(&demo);
                assert!(live_with_demo(&a(&reversed)).is_some(), "{reversed:?} must be refused");
            }
        }
        assert_eq!(live_with_demo(&a(&["--demo", "--real-layout", "--list-layout"])), None);
    }

    #[test]
    fn demo_switches() {
        let d = demo_options(&a(&["--demo", "--demo-frame", "15", "--demo-time", "7:05", "--demo-monitors", "2"])).unwrap();
        assert_eq!((d.frame, d.time_min, d.monitors), (Some(15.0), 425, 2));
        assert_eq!(demo_options(&a(&["--demo", "--demo-frame", "7.5"])).unwrap().frame, Some(7.5));
        for bad in ["NaN", "inf", "-0.5", "15.1", "x"] {
            assert!(demo_options(&a(&["--demo-frame", bad])).is_err(), "{bad}");
        }
        assert_eq!(demo_options(&a(&["--demo"])).unwrap(), demo::Demo::default());
        assert!(demo_options(&a(&["--demo-frame", "16"])).is_err());
        assert!(demo_options(&a(&["--demo-time", "25:00"])).is_err());
        assert!(demo_options(&a(&["--demo-monitors", "5"])).is_err());
        assert!(demo_options(&a(&["--demo", "--real-layout"])).unwrap().real_layout);
    }

    #[test]
    fn help_lists_every_switch() {
        for s in WITH_VALUE.iter().chain(WITHOUT_VALUE.iter()).filter(|s| **s != "-h") {
            assert!(HELP.contains(s), "{s}");
        }
        assert!(!HELP.to_ascii_lowercase().contains(concat!("j", "as")));
    }
}
