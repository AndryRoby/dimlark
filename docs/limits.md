# Limits and known issues

What dimlark does not do, and what depends on your hardware.

## Monitors

- **External monitors over DDC/CI only.** The built-in panel of a laptop is not controlled. It does not get a
  slider.
- **DDC/CI must be on.** Many monitors have a DDC/CI switch in their own on-screen menu, sometimes off by default. A
  monitor that does not answer stays in the panel as "DDC/CI not available".
- **Cables, docks and adapters.** Some docks, KVM switches and converters (for example USB-C or DisplayPort to HDMI) do
  not pass DDC/CI through. A direct cable is the first thing to try.
- **0 % is the monitor's own minimum.** dimlark sends 0 over DDC/CI; how dark that is, and how many steps the monitor
  really has, is up to the monitor.
- **DDC/CI is slow by design.** A monitor takes a moment for each change. dimlark sends changes from a separate worker
  per monitor, so the panel does not wait, but a monitor may lag behind the slider.

## Night light

- The night light changes the colour ramp of the graphics card, per monitor. Windows limits how far a ramp may go; when
  your temperature is warmer than that limit, the panel says "Windows allows down to ... K" and the rest is done with
  the colour filter of Windows Magnifier for the whole screen.
- The Magnifier colour filter is visible on screenshots and screen recordings too.
- Each monitor's original ramp comes back when the night light is off, when dimlark exits, on sign-out and after a
  crash. When dimlark is ended by force (Task Manager), its night light ramp stays until the next start, which sets
  that monitor back to linear. If colours ever stay warm, run `dimlark.exe --reset-colors`.
- The night light has been used on external monitors only.
- The Windows "Night light" and other colour tools change the same ramp. Use one of them at a time.
- **Colour calibration.** Night light and colour calibration (an ICC profile with a VCGT tag, a hardware calibrator,
  another colour tool) use the same per-monitor colour ramp. dimlark does not write the ramp until you turn night light
  on (except its own left-over night light ramp at start, see above). Then it remembers each monitor's current ramp and puts that exact ramp back when night light goes off or the app
  exits; while night light is on, the calibration curve is replaced by the night light ramp. If a monitor's ramp cannot
  be read, night light is refused for that monitor and the panel says why. `--reset-colors` sets a linear ramp (it also
  clears a calibration).
- **HDR.** dimlark has no HDR-specific code and was not tried with HDR turned on. With HDR on, Windows may ignore the
  colour ramp and the Magnifier filter, or map them differently.
- **Magnifier filter.** It applies to the whole screen, not to one monitor.

## Windows

- Windows 10 (version 1703 or newer, for per-monitor DPI) and Windows 11, x64 only. Windows 10 has not been tried;
  dimlark was built and checked on Windows 11.
- Two apps that change brightness or colours at the same time fight each other. Quit the other one first.
- A keyboard shortcut that another program already uses cannot be taken; the settings window says so.
- The exe is not code signed, so SmartScreen may warn once.
- When `config.json` or `state.json` cannot be written (read only, locked, disk full), the settings window shows
  "Not saved" with the reason and the log gets one line; the file on disk stays as it was.

## What the release was checked with

- Unit tests for the settings file, the evening and morning plan, the night light plan and colour ramp, the monitor
  layout and names, the Startup shortcut and the texts.
- The demo mode (`--demo`), which uses made-up monitors and never sends DDC/CI.
- The memory and CPU numbers in [performance.md](performance.md) come from the demo mode as well.

On your own setup, try the sliders and the night light once while you watch the screen.
