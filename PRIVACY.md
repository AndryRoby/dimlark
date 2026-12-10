# Privacy

dimlark makes no network connection of any kind: no telemetry, no crash reports, no update check. It has no network
code. Everything below stays on your PC.

## What it reads

- The list of monitors and their place in the Windows display layout (`EnumDisplayMonitors`, `GetMonitorInfoW`).
- The model name of each monitor from its EDID in the registry (`HKEY_LOCAL_MACHINE\SYSTEM\CurrentControlSet\Enum\DISPLAY`),
  read only.
- The brightness of each monitor over DDC/CI.
- The Windows Night light settings: two registry values named `Data` under
  `HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\CloudStore\Store\DefaultAccount\Current`, in the keys
  `default$windows.data.bluelightreduction.bluelightreductionstate` (on or off) and
  `default$windows.data.bluelightreduction.settings` (strength and schedule). dimlark reads them at start, watches the
  two keys for changes (so that the panel shows what Windows shows), and reads them again before every change. The
  schedule is only shown, never written. `dimlark.exe --night-light-status` only reads them.
- Your Windows language, light or dark mode and accent colour (`HKEY_CURRENT_USER`, read only), to match the window.
- Its own files listed below.

## What it writes

- Brightness to your monitors over DDC/CI, when you move a slider, use a shortcut or the wheel, or when the evening
  dimming and the morning return you turned on run.
- The Windows Night light, only as a result of your own click, drag, mouse wheel, key, shortcut or `--night-light`,
  plus two clean-ups: at start, a live preview flag left by a dimlark that was ended by force is cleared, and at quit,
  sign-out or shutdown a strength that is still waiting is written and the flag cleared. It writes the two `Data` values above: the state to turn it on or off, and the settings
  to set its strength (with the Night light on, it also sets and then clears the live preview flag in the settings
  value so Windows updates the screen, and turning Night light on or off clears a lingering preview flag if one was
  left). Only the on or off mark, the strength, the live preview flag and the times kept in them change; no key is
  created, and a value in a format dimlark does not recognise is never written. The write is read back and compared.
  dimlark does not write the Night light on a schedule of its own. During a slider drag while
  Night light is on, strength updates are coalesced (at most every 200 ms, slowing to once per second if the timestamp
  runs 5 seconds ahead of the clock), the preview flag is cleared shortly after you let go, and any pending strength or
  active preview flag is flushed when dimlark closes. If clearing the flag fails, dimlark tries again once a second, at
  most five times. While Night light is off, drag writes are coalesced to once per
  second without turning preview on.
- `dimlark.exe --reset-colors` (only when you run it, for a warm colour curve left by version 0.1.x) sets a linear
  colour ramp on every monitor; this also clears a calibration curve until Windows or your calibration tool loads it
  again. dimlark 0.2.0 writes no colour ramp otherwise.
- `%APPDATA%\dimlark\config.json`: your settings. It is written through a temporary file
  (`config.json.<process id>.tmp`) that is renamed over the old one. A file that cannot be read as settings is renamed to
  `config.corrupt.json` (an older one is kept, the next gets `config.corrupt.1.json` and so on).
- `%APPDATA%\dimlark\state.json`: the state of the evening dimming (it has no Night light state since 0.2.0), so that a restart or sleep in the
  evening continues where it was (`state.corrupt.json` the same way as above).
- `%APPDATA%\dimlark\log.txt`: a short log of what was sent to which monitor and the result: the display name
  (for example `\\.\DISPLAY2`), the monitor model, percentages, error codes and times. At about 256 kB it is moved to
  `log.1.txt`, so there are at most about 512 kB.
- With `--config <file.json>`, the same three files go to the folder of that file instead.
- `dimlark.lnk` in your Startup folder (`shell:startup`), only when you turn on "Start with Windows", and removed when
  you turn it off. Apart from the two Night light values above, dimlark writes nothing to the registry.
- `dimlark.exe --shortcut <file.lnk>`, `--write-icon <file.ico>` and `--snapshot <file.bmp>` write only the file you
  name.

## What it does not do

- `dimlark.exe --demo` and `--snapshot` use made-up monitors and a made-up Night light: no DDC/CI, no Night light
  registry values, no colour changes, no settings files, no log.
- It sends nothing anywhere. To remove everything, see the FAQ in [README.md](README.md).
