# Settings file

dimlark needs no settings. The settings window (right-click the tray icon, Settings) writes everything below for you;
this page is for those who prefer to edit the file or copy it to another PC.

## Where

- `%APPDATA%\dimlark\config.json`, or the file given with `dimlark.exe --config <file.json>` (the path is made
  absolute; `state.json` and `log.txt` then live next to that file).
- The file is read when dimlark starts. Quit dimlark before you edit it by hand.
- `dimlark.exe --check-config <file.json>` prints what dimlark reads from a file and every item it cannot use, without
  opening a window and without touching the monitors.

## Example

```json
{
  "version": 1,
  "language": "auto",
  "start_with_windows": false,
  "wheel_step": 5,
  "hotkeys": {
    "all_brighter": "Ctrl+Alt+PgUp",
    "all_darker": "Ctrl+Alt+PgDn",
    "one_brighter": "Ctrl+Alt+Shift+PgUp",
    "one_darker": "Ctrl+Alt+Shift+PgDn",
    "evening": "Ctrl+Alt+Home",
    "night_light": "Ctrl+Alt+End"
  },
  "evening": { "enabled": true, "start": "21:00", "target": 25, "fade_minutes": 30 },
  "morning": {
    "time": "7:00",
    "levels": [
      { "model": "Studio 27", "position": "main", "percent": 70 },
      { "model": "Office 24", "position": "left", "percent": 55 }
    ]
  }
}
```

## Keys

| Key | Default | Values |
| --- | --- | --- |
| `version` | `1` | format version |
| `language` | `"auto"` | `"auto"` (your Windows language), `"en"`, `"sk"` |
| `start_with_windows` | `false` | `true` puts `dimlark.lnk` into your Startup folder, `false` removes it |
| `wheel_step` | `5` | percent per step of the mouse wheel over the tray icon: `1`, `2`, `5`, `10` or `20` |
| `hotkeys.all_brighter` | `"Ctrl+Alt+PgUp"` | all monitors 10% brighter |
| `hotkeys.all_darker` | `"Ctrl+Alt+PgDn"` | all monitors 10% darker |
| `hotkeys.one_brighter` | `"Ctrl+Alt+Shift+PgUp"` | the monitor under the mouse 10% brighter |
| `hotkeys.one_darker` | `"Ctrl+Alt+Shift+PgDn"` | the monitor under the mouse 10% darker |
| `hotkeys.evening` | `"Ctrl+Alt+Home"` | evening dimming on and off |
| `hotkeys.night_light` | `"Ctrl+Alt+End"` | Windows Night light on and off |
| `evening.enabled` | `false` | evening dimming on or off |
| `evening.start` | `"20:30"` | `"H:MM"` from `18:00` to `23:30` |
| `evening.target` | `30` | brightness in percent at the end of the fade, `0` to `100` |
| `evening.fade_minutes` | `20` | length of the fade, `5` to `60` |
| `morning.time` | `"7:00"` | `"H:MM"` from `5:00` to `10:00`; the evening ends and the day brightness comes back |
| `morning.levels` | `[]` | day brightness per monitor (see below); empty means the brightness from before the evening |

### Shortcuts

A shortcut is written as modifiers and one key joined with `+`: `Ctrl`, `Alt`, `Shift`, `Win`, then a letter, a digit,
`F1` to `F24`, `PgUp`, `PgDn`, `Home`, `End`, `Left`, `Up`, `Right`, `Down`, `Ins`, `Del`, `Space`, `Enter`, `Tab`,
`Back`, `Pause`, `PrtSc`, `Num0` to `Num9` and a few more. An empty string `""` turns the shortcut off. When another
program already uses a shortcut, the settings window says so.

### Morning levels

Each item of `morning.levels` has `percent` (`0` to `100`) and at least one of:

- `model`: the model name the monitor reports in its EDID, as shown in the panel;
- `position`: `main`, `left`, `right`, `top` or `bottom`, its place in the Windows layout relative to the main monitor,
  with a number for a second one in the same direction (`left 2`).

dimlark pairs items with monitors in this order: model and position both match; otherwise the same model in the same
order among monitors of that model; otherwise only the position, for an item without a model. Each item is used at most
once, and items that fit no monitor are ignored. Setting the morning brightness in the settings window writes these items
for you.

## When something is wrong

- An item with a wrong type or a value out of range is ignored and its default is used; the rest of the file still
  applies. `--check-config` lists such items.
- A file that is not valid JSON is renamed to `config.corrupt.json` and defaults are used. An older corrupt file is kept; the next one gets `config.corrupt.1.json`, `config.corrupt.2.json` and so on.
- A file that exists but cannot be read (for example locked by another program) is never overwritten.
- Keys dimlark does not know stay in the file when the settings window saves it.
- Since 0.2.0 there is no `night_light` object. The Night light (on or off, strength, schedule) is kept by Windows, not
  in this file. An old `night_light` key from 0.1.x is read without an error, ignored and not written back when the settings window saves, and
  `--check-config` prints "night_light: ignored since 0.2.0".
