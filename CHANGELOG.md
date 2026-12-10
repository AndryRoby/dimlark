# Changelog

All notable changes to this project are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [0.2.0] - 2026-12-10

dimlark now switches the real Windows Night light and changes its strength from the panel. Coming from 0.1.x with a
screen that stayed warm: run `dimlark.exe --reset-colors` once; `--reset-colors` is kept for that.

### Changed

- The night light now controls the real Windows Night light instead of drawing its own warm filter, so dimlark and
  Windows settings always show the same state. Dragging the strength with Night light on was checked by eye on
  Windows 11 build 26300 with a pre-release build; other builds not tried, see `docs/limits.md`.
- The night light row in the panel has an on and off switch and a strength slider from 0 to 100%, the same range as
  Windows. The schedule is left to Windows and works when dimlark is not running; the settings window links to it.
- Ctrl+Alt+End switches the Windows Night light on and off.
- When Windows Night light cannot be controlled (the settings are in a format dimlark does not know), the row says so and
  offers the Windows settings.

### Added

- `--night-light-status` prints the Windows Night light state and strength and changes nothing.
- The mouse wheel over a slider in the panel changes that slider, including the Night light strength.
- The settings window is never taller than the screen; the rest scrolls with the mouse wheel, the arrow keys, Page Up,
  Page Down, Home and End.
- Keyboard in the panel and the settings window: Tab and Shift+Tab move between the controls, the arrow keys, Page Up,
  Page Down, Home and End change a slider, Space and Enter switch or open (checked with unit tests and snapshots, not
  yet by pressing keys).
- A live preview flag of the Night light left behind (dimlark ended by force) is cleared at the next start; a sign-out
  or shutdown writes a strength that is still waiting, like Quit.
- `--night-light on|off|toggle|0-100` switches Windows Night light or sets its strength, then exits. It was watched
  once, on 9 December 2026 with an earlier build, and no change on screen was seen; see `docs/limits.md`.
- `--snapshot` takes `--focus <n>`: the picture shows the keyboard focus on that place of the Tab order.

### Removed

- The own night light: the colour curve of the graphics card, the Windows Magnifier colour filter, the 6500 K to 2700 K
  temperature, the evening schedule of the night light and `--list-colors`, `--probe-temperature` and `--probe-magnifier`.
- The `night_light` key of `config.json`. An old one is ignored and `--check-config` says "ignored since 0.2.0".

## [0.1.1] - 2026-12-08

### Fixed

- Runs on Windows without the Visual C++ runtime: the C runtime is now linked into the exe.

## [0.1.0] - 2026-12-08

First public release.

### Added

- A tray icon and a small panel with one slider per monitor, brightness over DDC/CI.
- An evening dimming plan, a morning return to the saved levels and a night light.
- Keyboard shortcuts and the mouse wheel over the tray icon.
- English and Slovak texts, chosen from Windows or in the settings.
- A demo mode (`--demo`) with made-up monitors for screenshots and measuring.
