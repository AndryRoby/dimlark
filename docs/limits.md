# Limits and known issues

What dimlark does not do, and what depends on your hardware.

## Monitors

- **External monitors over DDC/CI only.** The built-in panel of a laptop is not controlled. It does not get a
  slider.
- **DDC/CI must be on.** Many monitors have a DDC/CI switch in their own on-screen menu, sometimes off by default. A
  monitor that does not answer stays in the panel as "DDC/CI not available".
- **Cables, docks and adapters.** Some docks, KVM switches and converters (for example USB-C or DisplayPort to HDMI) do
  not pass DDC/CI through. A direct cable is the first thing to try.
- **0% is the monitor's own minimum.** dimlark sends 0 over DDC/CI; how dark that is, and how many steps the monitor
  really has, is up to the monitor.
- **DDC/CI is slow by design.** A monitor takes a moment for each change. dimlark sends changes from a separate worker
  per monitor, so the panel does not wait, but a monitor may lag behind the slider.

## Night light

dimlark changes the settings of the real Night light of Windows. It does not draw a filter of its own. A strength
change while Night light is on sets the live preview flag of the settings value (field 70), the way Windows Settings
drives its own slider, and clears it again after the slider is released.

What was checked by eye, on one PC with Windows 11 build 26300: dragging the strength slider in the panel with Night
light on, with a pre-release build of 0.2.0 (10 December 2026). The switch in the panel has not been checked by eye on
its own. The command line switch was watched once, on 9 December 2026 with an earlier build, and no change on screen was
seen; it has not been checked by eye since. The release build changes how the preview flag is cleared, retries a
failed clear, stores a strength that is still waiting before a switch, and adds the mouse wheel and the keyboard on
the strength slider; those changes were checked with unit tests on a made-up registry, not by eye. Other builds have
not been checked; if you try one, an issue with the output of `dimlark.exe --night-light-status` and `winver` helps.

- **Undocumented format.** Microsoft has no official interface for the Night light. dimlark reads and changes the two
  registry values (`Data`) that Windows uses for its state and its settings (see [PRIVACY.md](../PRIVACY.md) for the
  keys). Their format is not documented. It was read on Windows 11 build 26300 only.
- **A Windows update may break it.** If the values have a shape dimlark does not know, it writes nothing, the Night
  light row says "Can't control Windows Night light" and offers the Windows settings. Nothing else in dimlark is
  affected.
- **Whole PC, not per monitor.** The Windows Night light applies to the whole PC. The per-device keys with a GUID
  that Windows may also keep are not read or changed by dimlark.
- **The schedule is Windows'.** dimlark shows whether Windows turns the Night light on by itself and has a link to the
  Windows settings (`ms-settings:nightlight`), but it does not change the schedule. The schedule works when dimlark is
  not running.
- **A long drag is written about once a second.** dimlark always raises the time stamp of the settings value,
  because a tool that writes these values ([BatteryHUD](https://github.com/Whatevser/BatteryHUD-Snapdragon)) reports
  that Windows ignores a change otherwise. While you drag, dimlark writes at most every 200 ms and lets the stamp run
  at most 5 seconds ahead of the clock. After about one second of continuous dragging dimlark then writes once a
  second, and a new drag within a few seconds starts that way. The value where you let go is always written. Whether
  Windows also takes a repeated stamp, which would avoid this, has not been tested.
- **Strength.** 0 to 100%, the same as the slider in Windows settings. Dragging the strength slider in dimlark does
  not turn the Night light on, as in Windows; it only sets the strength.
- **Other colour tools.** f.lux and other tools that change the colour curve of the graphics card are separate from
  the Windows Night light and may be combined with it. dimlark does not touch them and writes no colour curve.
  An older curve left by dimlark 0.1.x can be cleared once with `dimlark.exe --reset-colors` (a linear ramp, which also
  clears a calibration curve until Windows or your calibration tool loads it again).
- **HDR.** dimlark has no HDR-specific code and was not tried with HDR turned on; what the Night light does on an HDR
  screen is up to Windows.

## Windows

- Windows 10 (version 1703 or newer, for per-monitor DPI) and Windows 11, x64 only. Windows 10 has not been tried;
  dimlark was built and checked on Windows 11.
- Two apps that change brightness or colours at the same time fight each other. Quit the other one first.
- A keyboard shortcut that another program already uses cannot be taken; the settings window says so.
- The exe is not code signed, so SmartScreen may warn once.
- The panel and the settings window work with the keyboard: Tab and Shift+Tab move between the controls, the arrow
  keys change a slider by 1% (the evening target by 5%), Page Up and Page Down by 10% (20%), Home and End go to the
  ends, Space and Enter switch or open. The focus ring shows after the first key. In the settings window Up and Down
  also move between the rows, and with no row focused the keys scroll. This was checked with unit tests and with
  pictures from `--snapshot --focus`, not by pressing keys on a real screen.
- dimlark draws its own controls and does not describe them to screen readers yet (no UI Automation and no MSAA).
- When `config.json` or `state.json` cannot be written (read only, locked, disk full), the settings window shows
  "Not saved" with the reason and the log gets one line; the file on disk stays as it was.

## What the release was checked with

- Unit tests for the settings file, the evening and morning plan, the reading and writing of the Night light values
  including the live preview flag (on a made-up registry), the monitor
  layout and names, the Startup shortcut and the texts.
- The demo mode (`--demo`), which uses made-up monitors and never sends DDC/CI.
- The memory and CPU numbers in [performance.md](performance.md) come from the demo mode as well.
- Dragging the strength slider in the panel with Night light on, checked by eye on Windows 11 build 26300 with a
  pre-release build of 0.2.0 (10 December 2026). The release build itself was not checked by eye; what changed in its
  Night light writes since then is covered by the unit tests above.
- Unit tests for the keyboard order and steps of the panel and the settings window, and for the order of a switch, a
  drag and the clearing of the preview flag.

On your own setup, try the sliders and the night light once while you watch the screen.
