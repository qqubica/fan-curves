# fan-tray — the icon in the notification area

It opens the window, shows how the fans are doing, and is the one to say so when a fan stands still while no window is open. The daemon
is resident and the window disposable, so there is nothing to "minimise" into it, and closing the icon stops nothing.

- **It runs without administrator rights on purpose.** Whatever the elevated daemon started would be elevated too, and the window must
  not be.
- `state.rs` is pure and tested: what the icon shows (`Mood`), the tooltip (one line per channel, at most 127 characters), and when to
  speak up (`Watch`). `tray.rs` is Win32.
- **It interrupts for a fault only**: a fan that gets power and does not turn, the heat guard, a daemon that stays away for 20 s. The
  same sentence once a day, and other numbers in it do not make it another one. Never for something that works.
- **It is the last one to notice that nobody drives the fans** (`fan_core::client::fans_are_orphaned`: no daemon answers, and
  `firmware.json` is still there). Then it does not say that the BIOS has them, it shows the alarm, and it starts the logon task, at most
  once a minute. A daemon that was ended in good order leaves no such file and stays ended.
- The icon is dim while the curves do not run, and has an amber dot while a fan stands still, the heat guard works or nobody drives the
  fans.
- The hidden window is an ordinary one. A message-only window does not get `TaskbarCreated`, and the icon would be gone for good after a
  restart of Explorer. At logon the tray can be there before the taskbar is; it tries every 3 s until the icon is taken.
- A click opens the window. The menu has full speed for 15 minutes, stop, pause, and "Start the daemon" while none runs
  (`fan_core::client::start_daemon` runs its logon task, which has the rights that the tray lacks).
- The menu is dark through two undocumented functions of `uxtheme.dll` (ordinals 135 and 136). Without them it is white, and that is
  all.
- One icon per socket; a second start ends. `--open` opens the window and ends; other arguments mean nothing, because an old logon task
  can still pass some (`docs/lessons/tray-only-startup.md`).
- Windows 11 puts a new icon into the overflow; drag it onto the taskbar to keep it in sight.
- To see the icons: `TRAY_ICONS=folder cargo test -p fan-tray` writes them as raw RGBA.
