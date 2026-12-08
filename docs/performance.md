# Performance

dimlark sits in the tray all day, so it should cost next to nothing while it waits.

## Numbers

Version 0.1.1, the release build that is in the zip: `dimlark.exe`, 644,608 bytes (0.6 MB). MB on this page means
1,000,000 bytes.

Machine: Intel Core i7-10700F, Windows 11 (10.0.26300). Command: `dimlark.exe --demo --tray`, measured on 8 December
2026.

| | hidden in the tray | panel visible |
| --- | --- | --- |
| Private memory, run 1 | 3.5 MB | 3.5 MB |
| Private memory, run 2 | 3.5 MB | 3.5 MB |
| Working set, run 1 | 13.1 MB | 13.1 MB |
| Working set, run 2 | 13.2 MB | 13.2 MB |
| CPU, share of one core, run 1 | 0.00 % | 0.00 % |
| CPU, share of one core, run 2 | 0.00 % | 0.00 % |

These are numbers for one machine, not a promise.

## How they were measured

1. The exe was taken from the release zip, and its SHA-256 was checked against the zip before measuring.
2. `dimlark.exe --demo --tray` was started. The demo mode uses made-up monitors: no DDC/CI, no colour changes, no
   settings files. That keeps the measurement repeatable, and it also means the time of real DDC/CI calls is not in
   these numbers.
3. After 15 seconds of settling, the panel was visible for 60 seconds. Then it was hidden with `ShowWindow`, and after
   another 15 seconds of settling, measured hidden for 60 seconds. Private memory (`PrivateUsage`) and working set are
   read at the end of each period; CPU is the CPU time used in the period divided by its length.
4. The whole run was done twice. The app was then closed with `WM_CLOSE` and exited with code 0.

The panel in the demo does not change while it waits, so hiding it does not free memory: the numbers for hidden and
visible are the same.

## Check it on your machine

Start dimlark, wait a minute and run in PowerShell:

```powershell
$p = Get-Process dimlark
"{0:N1} MB private, {1:N1} MB working set" -f ($p.PrivateMemorySize64 / 1e6), ($p.WorkingSet64 / 1e6)
$a = $p.TotalProcessorTime; Start-Sleep 60; $p.Refresh()
"{0:N2} % of one core" -f (($p.TotalProcessorTime - $a).TotalSeconds / 60 * 100)
```

With real monitors the numbers also include the DDC/CI calls, which happen only when brightness changes (a slider, a
shortcut, the wheel, or the evening fade and the morning return).
