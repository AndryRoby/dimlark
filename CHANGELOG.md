# Changelog

All notable changes to this project are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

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
