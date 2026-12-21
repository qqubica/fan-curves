# fan-tray — the Windows tray launcher

Launcher only: the daemon is resident and the UI disposable, so there is
nothing to minimise into the tray. It runs **non-elevated on purpose** —
anything the elevated daemon spawned would inherit its token and the UI would
silently run as admin. Double-click opens the UI; the menu offers open,
pause/resume over IPC, and close tray, which does NOT stop the daemon. `--open`
launches the UI and exits; every other argument is ignored. Windows 11 files
new tray icons into the overflow flyout — drag it onto the taskbar to pin it.
