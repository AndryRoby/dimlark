# dimlark

Brightness for all your monitors from the tray, plus a switch and a strength slider for the Windows Night light.
One 0.6 MB exe, no network, no runtime.

![dimlark with three demo monitors: one slider for all of them, one slider per monitor, evening dimming and the Windows Night light](docs/demo.gif)

[Download](https://github.com/AndryRoby/dimlark/releases/latest) · Windows 11 (Windows 10 untested) · MIT

## Why dimlark?

| You want ... | dimlark ... |
| --- | --- |
| All monitors with one slider | moves every monitor at once and keeps the differences between them; each monitor also has its own slider |
| Really dark at night | goes down to 0%, the lowest level the monitor itself allows over DDC/CI |
| Dimmer evenings and normal mornings | dims smoothly from a time you choose and brings the day brightness back in the morning, once you turn it on |
| The Windows Night light next to your sliders | switches it on and off and updates its strength from 0 to 100%, the same range as Windows settings, by changing the settings Windows keeps for it (see the Night light section below); the schedule stays with Windows |
| Control without opening anything | tray panel, mouse wheel over the tray icon and keyboard shortcuts |
| A small native program | one exe of 0.6 MB written in Rust against the Win32 API, with no runtime to install, no browser engine and no third-party crates |
| No network | makes no network call at all, no telemetry, no update check |

## Features

- Monitors are detected automatically and named by their place in your Windows display layout (Main, Left, Right, Top,
  Bottom), with a small map of that layout next to each one. A change in Windows display settings shows up a moment later, with no restart.
- A monitor that does not answer DDC/CI stays in the list as "DDC/CI not available".
- Evening dimming over 5 to 60 minutes; the morning return goes to the brightness from before the evening, or to a
  brightness you set per monitor.
- The Night light row shows the real state of Windows, also after you change it in Windows settings.
- The panel and the settings window work with Tab, the arrow keys, Space and Enter (checked with unit tests and
  snapshots, not yet by pressing keys, see [docs/limits.md](docs/limits.md#windows)).
- English and Slovak, light and dark, per-monitor DPI.

## Screenshots

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/screenshot-dark.png">
  <img alt="The dimlark panel with demo monitors: All monitors, Left, Main and Bottom, evening dimming and the Windows Night light with its strength slider" src="docs/screenshot-light.png">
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
- Turn the mouse wheel over the tray icon to change all monitors (5% per step by default). In the open panel the
  wheel changes what is under it: a monitor row that monitor, the Night light strength slider the strength, the top
  of the panel all monitors.
- Keyboard shortcuts (all can be changed or turned off in Settings):

| Shortcut | Does |
| --- | --- |
| Ctrl+Alt+PgUp, Ctrl+Alt+PgDn | all monitors 10% brighter or darker |
| Ctrl+Alt+Shift+PgUp, Ctrl+Alt+Shift+PgDn | only the monitor under the mouse, 10% brighter or darker |
| Ctrl+Alt+Home | evening dimming on and off |
| Ctrl+Alt+End | Windows Night light on and off |

- A second start of `dimlark.exe` opens the panel of the running one.
- Command line (the other switches are in `dimlark.exe --help`):

| Switch | Does |
| --- | --- |
| `--night-light-status` | prints the Windows Night light state and strength; reads the registry, changes nothing |
| `--night-light on`, `off`, `toggle` | switches the Windows Night light, then exits (the one time it was watched, no change on screen was seen, see below) |
| `--night-light 0` to `100` | sets the strength of the Windows Night light in percent, then exits (not checked by eye) |
| `--reset-colors` | sets a linear colour ramp on all monitors and exits (only for a warm colour curve left by 0.1.x, see the FAQ) |
| `--list-monitors` | prints the brightness of all monitors; reads DDC/CI, writes nothing |
| `--demo` | made-up monitors and a made-up Night light; no DDC/CI, no Night light registry values, no settings files |
| `--check-config <file.json>` | prints what dimlark reads from a settings file and every item it cannot use |
| `--version`, `--help` | version and the list of all switches |

### The Windows Night light

dimlark switches the real Night light of Windows and sets its strength; it does not draw a filter of its own. Windows
has no official interface for this, so dimlark changes the settings Windows keeps in the registry, and if it does not
recognise them it changes nothing and offers the Windows settings instead. Dragging the strength slider in the panel
with Night light on was checked by eye on one PC with Windows 11 build 26300, with a pre-release build of 0.2.0. The
command line switch was watched once, on 9 December 2026 with an earlier build, and no change on screen was seen; it has
not been checked by eye since. Details: [docs/limits.md](docs/limits.md#night-light).

If the Night light works or fails on your Windows build, please open an
[issue](https://github.com/AndryRoby/dimlark/issues) with the output of `dimlark.exe --night-light-status` and `winver`.

## Settings

None are needed. Evening dimming, the morning return and Start with Windows are off until you turn them on.
"Settings" in the tray menu opens the settings window: keyboard shortcuts, mouse wheel step, evening, morning
brightness per monitor, the Windows Night light schedule (shown, with a link to change it in Windows), Start with
Windows and language.

Everything is stored in `%APPDATA%\dimlark\config.json` (or the file given with `--config <file.json>`):

| Key | Default | Meaning |
| --- | --- | --- |
| `language` | `auto` | `auto` (your Windows language), `en` or `sk` |
| `start_with_windows` | `false` | shortcut in your Startup folder |
| `wheel_step` | `5` | percent per wheel step: 1, 2, 5, 10 or 20 |
| `hotkeys` | see above | six shortcuts as text, for example `"Ctrl+Alt+PgUp"`, or `""` for none |
| `evening` | off, `20:30`, `30`, `20` | `enabled`, `start` (18:00 to 23:30), `target` percent, `fade_minutes` (5 to 60) |
| `morning` | `7:00`, no levels | `time` (5:00 to 10:00) and `levels`: brightness per monitor by model and position |

A `night_light` key from 0.1.x is ignored (the Night light is set in Windows). A broken file is renamed to `config.corrupt.json` and defaults are used; unknown keys stay when the window saves.
Every key with examples: [docs/config.md](https://github.com/AndryRoby/dimlark/blob/main/docs/config.md).

## Performance

dimlark is meant to sit in the tray all day. Measured on version 0.2.0, the release build that is in the zip, with
`--demo --tray` (simulated monitors, so the time of real DDC/CI calls is not in these numbers). Intel Core i7-10700F,
Windows 11, two runs, each 60 seconds after 15 seconds of settling:

| | hidden in the tray | panel visible |
| --- | --- | --- |
| Private memory | 3.6 MB | 3.6 MB |
| Working set | 13.2 to 13.3 MB | 13.2 MB |
| CPU, share of one core | 0.00% | 0.00% |

The ranges are the two runs. Hiding the panel does not lower the memory.
`dimlark.exe` is 643,072 bytes (0.6 MB). MB here means 1,000,000 bytes. They are numbers for one machine, not a promise.
[docs/performance.md](docs/performance.md) shows how they were measured and how to check them on your machine.

## How it compares

Stars and technology as reported by GitHub on 8 December 2026. The last column uses only what each project says in its
own README on that day. We did not measure other apps' memory.

| Project | Technology | Stars | License | What its README says |
| --- | --- | --- | --- | --- |
| [Twinkle Tray](https://github.com/xanderfrangos/twinkle-tray) | JavaScript and Electron | 9,511 | MIT | brightness sliders in the tray, brightness by time of day or when idle, hotkeys, DDC/CI and WMI |
| [Monitorian](https://github.com/emoacht/Monitorian) | C# | 4,854 | MIT | built-in and external monitors (external ones need DDC/CI), needs .NET Framework 4.8; hot keys and command-line options are add-ons of the Microsoft Store version on a subscription basis |
| dimlark | Rust and Win32 | new | MIT | one exe of 0.6 MB (the installer in the first row is 92.4 MB, see below), monitors named and mapped like your Windows display layout, the Windows Night light switch and strength, no network code, no third-party crates |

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
- The Night light has no official programming interface; dimlark changes the undocumented settings Windows keeps in
  the registry, tried on Windows 11 build 26300 only, for the whole PC. Details and what a long drag does:
  [docs/limits.md](docs/limits.md#night-light).
- Other tools that tint the colours (f.lux, a calibration curve) are separate from the Windows Night light and may be
  combined with it; dimlark does not touch them.
- Two apps that set brightness or colours at the same time fight each other. Close the other one first.
- dimlark draws its own controls and does not describe them to screen readers yet.
- The exe is not code signed.
- When the settings file cannot be written (read only or locked), the settings window says "Not saved" and the log
  has the reason; the change lasts until dimlark exits.

More detail: [docs/limits.md](docs/limits.md).

## FAQ

**Does it send anything out?** No. It has no network code.

**Why do my monitors not show a slider?** The monitor shows "DDC/CI not available" when it does not answer. Turn on
DDC/CI in its menu, or try a direct cable without a dock or adapter.

**The colours stayed warm after version 0.1.x.** Version 0.1.x drew its own warm colour curve; version 0.2.0 does not
use it any more. If a curve stayed on a monitor, run `dimlark.exe --reset-colors` once (a linear ramp, which also
clears a calibration curve). A warm screen from the Windows Night light is something else: turn it off in the panel,
with Ctrl+Alt+End or in Windows settings.

**The Night light row says "Can't control Windows Night light".** dimlark did not recognise the Windows settings, so it
changes nothing. Use the link in the row to open the Windows settings. If the Night light was never used on this PC,
Windows may not have created its settings yet: turn it on once in the Windows settings, then dimlark can switch it.

**How do I remove it all?** Turn off "Start with Windows", quit dimlark, then delete the exe and `%APPDATA%\dimlark`.

**Slovak?** Yes. The window follows your Windows language, or set `language` in the settings.

If dimlark saves you a click a day, a star helps others find it.

## More tiny native tools

- [TrayHawk](https://github.com/AndryRoby/trayhawk): all your Claude Code sessions and accounts in a tray window, no network.

## License

MIT, see [LICENSE](LICENSE). See also [CHANGELOG.md](CHANGELOG.md), [CONTRIBUTING.md](CONTRIBUTING.md) and
[SECURITY.md](SECURITY.md).

Not affiliated with Twinkle Tray, Monitorian, Microsoft or any monitor maker.

Made by ARLing s. r. o.
