# Privacy

dimlark makes no network connection of any kind: no telemetry, no crash reports, no update check. It has no network
code. Everything below stays on your PC.

## What it reads

- The list of monitors and their place in the Windows display layout (`EnumDisplayMonitors`, `GetMonitorInfoW`).
- The model name of each monitor from its EDID in the registry (`HKEY_LOCAL_MACHINE\SYSTEM\CurrentControlSet\Enum\DISPLAY`),
  read only.
- The brightness of each monitor over DDC/CI.
- The colour ramp of each monitor (at start, to see whether it is normal; when the night light turns on, to keep it
  for putting it back; and to check how warm Windows lets it go).
- Your Windows language, light or dark mode and accent colour (`HKEY_CURRENT_USER`, read only), to match the window.
- Its own files listed below.

## What it writes

- Brightness to your monitors over DDC/CI, when you move a slider, use a shortcut or the wheel, or when the evening
  dimming and the morning return you turned on run.
- The colour ramp of your monitors, only for the night light, and the colour filter of Windows Magnifier when the
  ramp cannot go warm enough. The colour ramp is the same one a colour calibration uses (an ICC profile with a VCGT
  tag, a calibrator, another colour tool). Until you turn the night light on, dimlark does not write it. When you turn
  it on, dimlark first reads and keeps in memory the ramp each monitor has, and puts exactly that ramp back when the
  night light goes off, when dimlark exits (also at Windows sign-out or shut down) and when it crashes. While the night light is
  on, that ramp replaces your calibration curve. A monitor whose ramp cannot be read gets no night light.
  The one write at start: if a monitor still has a night light ramp of dimlark (left when dimlark was ended by force),
  that monitor goes back to a linear ramp. `dimlark.exe --reset-colors` sets a linear ramp on every monitor (this also
  clears a calibration curve until Windows or your calibration tool loads it again).
- `%APPDATA%\dimlark\config.json`: your settings. It is written through a temporary file
  (`config.json.<process id>.tmp`) that is renamed over the old one. A file that cannot be read as settings is renamed to
  `config.corrupt.json` (an older one is kept, the next gets `config.corrupt.1.json` and so on).
- `%APPDATA%\dimlark\state.json`: the state of the evening dimming and the night light, so that a restart or sleep in the
  evening continues where it was (`state.corrupt.json` the same way as above).
- `%APPDATA%\dimlark\log.txt`: a short log of what was sent to which monitor and the result: the display name
  (for example `\\.\DISPLAY2`), the monitor model, percentages, error codes and times. At about 256 kB it is moved to
  `log.1.txt`, so there are at most about 512 kB.
- With `--config <file.json>`, the same three files go to the folder of that file instead.
- `dimlark.lnk` in your Startup folder (`shell:startup`), only when you turn on "Start with Windows", and removed when
  you turn it off. dimlark never writes to the registry.
- `dimlark.exe --shortcut <file.lnk>`, `--write-icon <file.ico>` and `--snapshot <file.bmp>` write only the file you
  name.

## What it does not do

- `dimlark.exe --demo` and `--snapshot` use made-up monitors: no DDC/CI, no colour changes, no settings files, no log.
- It sends nothing anywhere. To remove everything, see the FAQ in [README.md](README.md).
