# dimlark

A tiny native Windows tray app for the brightness of all your monitors over DDC/CI, with a night light.

![dimlark with three demo monitors: one slider for all of them, one slider per monitor, evening dimming and the night light](docs/demo.gif)

[Download](https://github.com/AndryRoby/dimlark/releases/latest) · Windows 11 (Windows 10 untested) · MIT

## Why dimlark?

| You want ... | dimlark ... |
| --- | --- |
| All monitors with one slider | moves every monitor at once and keeps the differences between them; each monitor also has its own slider |
| Really dark at night | goes down to 0 %, the lowest level the monitor itself allows over DDC/CI |
| Dimmer evenings and normal mornings | dims smoothly from a time you choose and brings the day brightness back in the morning, once you turn it on |
| A night light | warms the colours from 6500 K down to 2700 K, by hand or every evening |
| Control without opening anything | tray panel, mouse wheel over the tray icon and keyboard shortcuts |
| A small native program | one exe of 0.6 MB written in Rust against the Win32 API, with no runtime to install, no browser engine and no third-party crates |
| No network | makes no network call at all, no telemetry, no update check |

## Features

- One "All monitors" slider and one slider per monitor, brightness over DDC/CI.
- Monitors are found by themselves and named by their place in your Windows display layout (Main, Left, Right, Top,
  Bottom), with a small map of that layout next to each one. A change in Windows display settings shows up a moment later, with no restart.
- A monitor that does not answer DDC/CI stays in the list as "DDC/CI not available".
- Evening dimming: from a start time to a target brightness, smoothly over 5 to 60 minutes.
- Morning return at a time you pick: to the brightness from before the evening, or to a brightness you set per monitor.
- Night light from 6500 K to 2700 K through the colour ramp of the graphics card, on each monitor separately. Where
  Windows does not allow a warm enough ramp, the rest is done with the colour filter of Windows Magnifier.
- Keyboard shortcuts for all monitors, for the monitor under the mouse, for evening dimming and for the night light.
- English and Slovak, light and dark, per-monitor DPI.

## Screenshots

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshot-dark.png">
  <img alt="The dimlark panel with demo monitors: All monitors, Left, Main and Bottom, evening dimming and night light" src="docs/screenshot-light.png">
</picture>

The third demo monitor, Bottom, plays a monitor that does not answer DDC/CI: it stays in the list with
"DDC/CI not available" and no slider, the way a real one would.

## Install

Download the zip from [Releases](https://github.com/AndryRoby/dimlark/releases/latest), unpack it and run `dimlark.exe`.

The exe is not code signed, so Windows SmartScreen may stop it once. Click "More info", then "Run anyway".

### Optional

- To check the download, compare `Get-FileHash` of the zip with the line in `SHA256SUMS` from the same release page.
- To start it with Windows, turn on "Start with Windows" in Settings. It puts a shortcut `dimlark.lnk` into your
  Startup folder (`shell:startup`) and removes it when you turn the option off. No registry entry.
- To build it yourself: install Rust with rustup and run `cargo build --release` (the toolchain pinned in
  `rust-toolchain.toml` is 1.93.0); the exe lands in `target\release`. There are no third-party crates, see
  CONTRIBUTING.md.
- There is no winget package.

## Use

- Click the tray icon to open the panel with the sliders.
- Right-click the tray icon for the menu: Settings, Quit.
- Turn the mouse wheel over the tray icon to change all monitors (5 % per step by default).
- Keyboard shortcuts (all can be changed or turned off in Settings):

| Shortcut | Does |
| --- | --- |
| Ctrl+Alt+PgUp, Ctrl+Alt+PgDn | all monitors 10 % brighter or darker |
| Ctrl+Alt+Shift+PgUp, Ctrl+Alt+Shift+PgDn | only the monitor under the mouse, 10 % brighter or darker |
| Ctrl+Alt+Home | evening dimming on and off |
| Ctrl+Alt+End | night light on and off |

- A second start of `dimlark.exe` opens the panel of the running one.
- `dimlark.exe --demo` shows made-up monitors and touches nothing: no DDC/CI, no colour changes, no settings files.
- `dimlark.exe --reset-colors` sets a linear colour ramp on all monitors, should they ever stay warm (this also clears a calibration curve).
- `dimlark.exe --help` lists all switches.

## Settings

None are needed. Evening dimming, the morning return, the automatic night light and Start with Windows are off until
you turn them on. "Settings" in the tray menu opens the settings window: keyboard shortcuts, mouse wheel step,
evening, morning brightness per monitor, night light, Start with Windows and language.

Everything is stored in `%APPDATA%\dimlark\config.json` (or the file given with `--config <file.json>`):

| Key | Default | Meaning |
| --- | --- | --- |
| `language` | `auto` | `auto` (your Windows language), `en` or `sk` |
| `start_with_windows` | `false` | shortcut in your Startup folder |
| `wheel_step` | `5` | percent per wheel step: 1, 2, 5, 10 or 20 |
| `hotkeys` | see above | six shortcuts as text, for example `"Ctrl+Alt+PgUp"`, or `""` for none |
| `evening` | off, `20:30`, `30`, `20` | `enabled`, `start` (18:00 to 23:30), `target` percent, `fade_minutes` (5 to 60) |
| `morning` | `7:00`, no levels | `time` (5:00 to 10:00) and `levels`: brightness per monitor by model and position |
| `night_light` | off, `4000` | `auto` (every evening from the evening start) and `temperature` (2700 to 6500 K) |

A broken file is renamed to `config.corrupt.json` and defaults are used; unknown keys stay when the window saves.
Every key with examples: [docs/config.md](https://github.com/AndryRoby/dimlark/blob/main/docs/config.md).

## Performance

dimlark is meant to sit in the tray all day. Measured on version 0.1.1, the release build that is in the zip, with
`--demo --tray` (simulated monitors, so the time of real DDC/CI calls is not in these numbers). Intel Core i7-10700F,
Windows 11, two runs, each 60 seconds after 15 seconds of settling:

| | hidden in the tray | panel visible |
| --- | --- | --- |
| Private memory | 3.5 MB | 3.5 MB |
| Working set | 13.1 to 13.2 MB | 13.1 to 13.2 MB |
| CPU, share of one core | 0.00 % | 0.00 % |

Both runs gave the same numbers within the range shown. Hiding the panel does not lower the memory. `dimlark.exe` is
644,608 bytes (0.6 MB). MB here means 1,000,000 bytes. These are numbers for one machine, not a promise.
[docs/performance.md](docs/performance.md) shows how they were measured and how to check them on your machine.

## How it compares

Stars and technology as reported by GitHub on 8 December 2026. The last column uses only what each project says in its
own README on that day. We did not measure other apps' memory.

| Project | Technology | Stars | License | What its README says |
| --- | --- | --- | --- | --- |
| [Twinkle Tray](https://github.com/xanderfrangos/twinkle-tray) | JavaScript and Electron | 9,511 | MIT | brightness sliders in the tray, brightness by time of day or when idle, hotkeys, DDC/CI and WMI |
| [Monitorian](https://github.com/emoacht/Monitorian) | C# | 4,854 | MIT | built-in and external monitors (external ones need DDC/CI), needs .NET Framework 4.8; hot keys and command-line options are add-ons of the Microsoft Store version on a subscription basis |
| dimlark | Rust and Win32 | new | MIT | one exe of 0.6 MB (the installer in the first row is 92.4 MB, see below), monitors named and mapped like your Windows display layout, a night light, no network code, no third-party crates |

Release files on the same day: [Twinkle Tray v1.17.2](https://github.com/xanderfrangos/twinkle-tray/releases/tag/v1.17.2) is a 92.4 MB installer, Monitorian 4.16.16 a 0.57 MB installer zip
that needs .NET Framework. These are download sizes, not memory.

If something here is out of date, please open an issue.

## Privacy

No network, no telemetry, no update check. Details of everything dimlark reads and writes: [PRIVACY.md](PRIVACY.md).

## Limitations

- Built-in laptop panels are not supported; dimlark controls external monitors over DDC/CI only.
- DDC/CI must be turned on in the monitor's own menu. Some docks, adapters and converters do not pass DDC/CI through.
- Windows 10 is listed in the manifest but has not been tried; dimlark was built and checked on Windows 11.
- Brightness over DDC/CI depends on the monitor. On a new setup, try the sliders once while you watch the screen.
- The night light has been used on external monitors only. Below the warmest ramp that Windows allows, it uses the
  Windows Magnifier colour filter, which applies to the whole screen, not to one monitor, and also shows on screenshots.
- HDR: dimlark has no HDR-specific code and was not tried with HDR turned on. With HDR on, Windows may ignore the
  colour ramp and the Magnifier filter, or map them differently, so the night light may not look as it does in SDR.
- Night light and colour calibration (an ICC profile with a VCGT tag, a hardware calibrator, another colour tool) use
  the same per-monitor colour ramp. dimlark does not write the ramp until you turn night light on (the one exception:
  at start, its own night light ramp left on a monitor after dimlark was ended by force goes back to linear). Then it remembers
  each monitor's current ramp and puts that exact ramp back when night light goes off or the app exits; while night
  light is on, the calibration curve is replaced by the night light ramp. If a monitor's ramp cannot be read, night
  light is refused for that monitor and the panel says why. `--reset-colors` sets a linear ramp (it also clears a
  calibration).
- Two apps that set brightness or colours at the same time fight each other. Close the other one first.
- The exe is not code signed.
- When the settings file cannot be written (read only or locked), the settings window says "Not saved" and the log
  has the reason; the change lasts until dimlark exits.

More detail: [docs/limits.md](docs/limits.md).

## FAQ

**Does it send anything out?** No. It has no network code.

**Why do my monitors not show a slider?** The monitor shows "DDC/CI not available" when it does not answer. Turn on
DDC/CI in its menu, or try a direct cable without a dock or adapter.

**The colours stayed warm.** dimlark puts back each monitor's original ramp when the night light goes off and when it exits, and at
the next start it clears its own ramp left after it was ended by force. If they still stay warm, run
`dimlark.exe --reset-colors` (a linear ramp, which also clears a calibration curve).

**How do I remove it all?** Turn off "Start with Windows", quit dimlark, then delete the exe and `%APPDATA%\dimlark`.

**Slovak?** Yes. The window follows your Windows language, or set `language` in the settings.

## More tiny native tools

- [TrayHawk](https://github.com/AndryRoby/trayhawk): all your Claude Code sessions and accounts in a tray window, no network.

## License

MIT, see [LICENSE](LICENSE). See also [CHANGELOG.md](CHANGELOG.md), [CONTRIBUTING.md](CONTRIBUTING.md) and
[SECURITY.md](SECURITY.md).

Not affiliated with Twinkle Tray, Monitorian, Microsoft or any monitor maker.

Made by ARLing s. r. o.
