//! The icon, its menu and its messages, on plain Win32.

use std::sync::Mutex;
use std::time::Duration;

use fan_core::client::{fans_are_orphaned, start_daemon, Client};
use fan_core::proto::{Ack, JournalReply, Request, Status};
use fan_core::FixedUntil;
use windows_sys::core::w;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::*;
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::HiDpi::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::state::{describe, picture, Mood, Shown, Watch};

/// The icon reports what the mouse did to it.
const WM_ICON: u32 = WM_APP + 1;
/// The other thread has something new to show.
const WM_NEWS: u32 = WM_APP + 2;

/// The icon was chosen with the keyboard (NIN_SELECT | NINF_KEY).
const NIN_KEYSELECT: u32 = NIN_SELECT | 1;

const OPEN: usize = 1;
const PAUSE: usize = 2;
const STOP: usize = 3;
const FULL: usize = 4;
const START: usize = 5;
const LEAVE: usize = 6;

/// Slow on purpose: nobody looks at a tooltip every second.
const LOOK_EVERY: Duration = Duration::from_secs(3);
/// The timer for an icon that the taskbar did not take yet.
const AGAIN: usize = 1;
const AGAIN_MS: u32 = 3000;
const FULL_SECONDS: f64 = 900.0;

struct State {
    shown: Shown,
    /// What to say, in this order.
    say: Vec<String>,
    icon: HICON,
    /// What the icon was drawn for.
    drawn: Option<(Mood, i32)>,
}

// The handle is used on the window's thread only.
unsafe impl Send for State {}

static STATE: Mutex<State> = Mutex::new(State {
    shown: Shown { mood: Mood::Off, tip: String::new(), up: false, applying: false, stopped: false, full_speed: false },
    say: Vec::new(),
    icon: std::ptr::null_mut(),
    drawn: None,
});

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// Copies a text into a field of fixed size, and ends it.
fn put(field: &mut [u16], text: &str) {
    let text: Vec<u16> = text.encode_utf16().take(field.len() - 1).collect();
    field[..text.len()].copy_from_slice(&text);
    field[text.len()] = 0;
}

pub fn run() {
    // For a shortcut that opens the window.
    if std::env::args().any(|a| a == "--open") {
        open_window();
        return;
    }
    unsafe {
        let class = wide(&format!("FanCurvesTray {}", fan_core::ipc_socket_name()));
        // Held until the process ends.
        CreateMutexW(std::ptr::null(), 0, class.as_ptr());
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return;
        }
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        follow_the_dark_mode();
        let instance = GetModuleHandleW(std::ptr::null());
        let mut wc: WNDCLASSW = std::mem::zeroed();
        wc.lpfnWndProc = Some(on_message);
        wc.hInstance = instance;
        wc.lpszClassName = class.as_ptr();
        RegisterClassW(&wc);
        // Hidden, but a real window: one that is for messages only does not
        // hear that Explorer has restarted, and the icon would be gone for
        // good.
        let title = w!("Fan Curves");
        let none = std::ptr::null_mut();
        let hwnd =
            CreateWindowExW(0, class.as_ptr(), title, WS_OVERLAPPED, 0, 0, 0, 0, none, none, instance, std::ptr::null());
        if hwnd.is_null() {
            return;
        }
        let window = hwnd as isize;
        std::thread::spawn(move || watch(window));
        show_icon(hwnd);
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

fn unix_now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

/// Asks the daemon every few seconds, and tells the window when something
/// changed.
fn watch(window: isize) {
    let mut watch = Watch::default();
    let mut line: Option<Client> = None;
    loop {
        let now = unix_now();
        let mut say = Vec::new();
        let status = look(&mut line, &mut watch, &mut say, now);
        let orphaned = status.is_none() && fans_are_orphaned();
        if status.is_none() {
            line = None;
            let missed = watch.missed(now, orphaned);
            say.extend(missed.say);
            if missed.start {
                if let Err(e) = start_daemon() {
                    say.push(format!("The daemon does not start: {e}"));
                }
            }
        }
        let shown = describe(status.as_ref(), orphaned);
        let mut s = state();
        if s.shown != shown || !say.is_empty() {
            s.shown = shown;
            s.say.append(&mut say);
            drop(s);
            unsafe { PostMessageW(window as HWND, WM_NEWS, 0, 0) };
        } else {
            drop(s);
        }
        std::thread::sleep(LOOK_EVERY);
    }
}

fn look(line: &mut Option<Client>, watch: &mut Watch, say: &mut Vec<String>, now: f64) -> Option<Status> {
    if line.is_none() {
        *line = Client::connect().ok();
    }
    let c = line.as_mut()?;
    let status: Status = c.ask(&Request::Status { after: None }).ok()?;
    watch.met(status.journal);
    if watch.seen.is_some_and(|seen| status.journal > seen) {
        let j: JournalReply = c.ask(&Request::Journal { after: watch.seen? }).ok()?;
        say.extend(watch.news(&j.events, now));
    }
    Some(status)
}

fn open_window() {
    let Some(program) = std::env::current_exe().ok().map(|me| me.with_file_name("fan-ui.exe")) else { return };
    if let Ok(child) = std::process::Command::new(program).spawn() {
        // The click was ours, so the right to come to the front is too.
        unsafe { AllowSetForegroundWindow(child.id()) };
    }
}

/// Menus are white unless a program asks for the system's theme, and there is
/// no documented way to ask. These two exist since Windows 10 1903, and half
/// the world uses them; without them the menu is white.
unsafe fn follow_the_dark_mode() {
    unsafe {
        let lib = LoadLibraryExW(w!("uxtheme.dll"), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
        if lib.is_null() {
            return;
        }
        const SET_PREFERRED_APP_MODE: usize = 135;
        const FLUSH_MENU_THEMES: usize = 136;
        const ALLOW_DARK: i32 = 1;
        let find = |ordinal: usize| GetProcAddress(lib, ordinal as *const u8);
        if let (Some(set), Some(flush)) = (find(SET_PREFERRED_APP_MODE), find(FLUSH_MENU_THEMES)) {
            let set: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(set);
            let flush: unsafe extern "system" fn() = std::mem::transmute(flush);
            set(ALLOW_DARK);
            flush();
        }
    }
}

/// An icon from straight RGBA pixels.
unsafe fn make_icon(size: i32, mood: Mood) -> HICON {
    unsafe {
        let mut bi: BITMAPINFO = std::mem::zeroed();
        bi.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size,
            biHeight: -size, // the first row is the top one
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..std::mem::zeroed()
        };
        let mut bits = std::ptr::null_mut();
        let none = std::ptr::null_mut();
        let color = CreateDIBSection(none, &bi, DIB_RGB_COLORS, &mut bits, none, 0);
        if color.is_null() || bits.is_null() {
            return std::ptr::null_mut();
        }
        let out = std::slice::from_raw_parts_mut(bits.cast::<[u8; 4]>(), (size * size) as usize);
        for (to, p) in out.iter_mut().zip(picture(size as usize, mood).chunks_exact(4)) {
            let m = |c: u8| (u32::from(c) * u32::from(p[3]) / 255) as u8;
            *to = [m(p[2]), m(p[1]), m(p[0]), p[3]];
        }
        // An empty mask: the transparency is in the pixels.
        let mask = CreateBitmap(size, size, 1, 1, std::ptr::null());
        let info = ICONINFO { fIcon: 1, xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
        let icon = CreateIconIndirect(&info);
        DeleteObject(color);
        DeleteObject(mask);
        icon
    }
}

unsafe fn icon_data(hwnd: HWND) -> NOTIFYICONDATAW {
    let mut d: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    d.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    d.hWnd = hwnd;
    d.uID = 1;
    d
}

/// Bring the icon up to date, or put it there. It is not there at logon, when
/// this can run before the taskbar does, and after a crash of Explorer. While
/// the taskbar does not take it, a timer tries again.
unsafe fn show_icon(hwnd: HWND) {
    unsafe {
        let size = GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForSystem());
        let mut s = state();
        let wanted = (s.shown.mood, size);
        let old = s.icon;
        let new = s.drawn != Some(wanted);
        if new {
            s.icon = make_icon(size, s.shown.mood);
            s.drawn = Some(wanted);
        }
        let mut d = icon_data(hwnd);
        d.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP;
        d.uCallbackMessage = WM_ICON;
        d.hIcon = s.icon;
        put(&mut d.szTip, &s.shown.tip);
        drop(s);
        if Shell_NotifyIconW(NIM_MODIFY, &d) == 0 {
            if Shell_NotifyIconW(NIM_ADD, &d) != 0 {
                d.Anonymous.uVersion = NOTIFYICON_VERSION_4;
                Shell_NotifyIconW(NIM_SETVERSION, &d);
            } else {
                SetTimer(hwnd, AGAIN, AGAIN_MS, None);
            }
        }
        if new && !old.is_null() {
            DestroyIcon(old);
        }
    }
}

unsafe fn say(hwnd: HWND, text: &str) {
    unsafe {
        let mut d = icon_data(hwnd);
        d.uFlags = NIF_INFO;
        d.dwInfoFlags = NIIF_WARNING | NIIF_RESPECT_QUIET_TIME;
        put(&mut d.szInfoTitle, "Fan Curves");
        put(&mut d.szInfo, text);
        Shell_NotifyIconW(NIM_MODIFY, &d);
    }
}

fn ask(hwnd: HWND, request: Request) {
    let hwnd = hwnd as isize;
    std::thread::spawn(move || {
        let answer = Client::connect().and_then(|mut c| {
            c.ask::<Ack>(&request)?;
            c.ask::<Status>(&Request::Status { after: None })
        });
        state().shown = describe(answer.as_ref().ok(), answer.is_err() && fans_are_orphaned());
        unsafe { PostMessageW(hwnd as HWND, WM_NEWS, 0, 0) };
    });
}

unsafe fn show_menu(hwnd: HWND, x: i32, y: i32) {
    let now = state().shown.clone();
    let chosen = unsafe {
        let menu = CreatePopupMenu();
        let add = |id: usize, text: &str, ticked: bool| {
            AppendMenuW(menu, MF_STRING | if ticked { MF_CHECKED } else { 0 }, id, wide(text).as_ptr());
        };
        let line = || AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
        add(OPEN, "Open Fan Curves", false);
        SetMenuDefaultItem(menu, OPEN as u32, 0);
        line();
        if now.up {
            add(FULL, "Full speed for 15 minutes", now.full_speed);
            add(STOP, "Stop all fans", now.stopped);
            add(PAUSE, if now.applying { "Pause: leave the fans to the BIOS" } else { "Let the curves run" }, false);
        } else {
            add(START, "Start the daemon", false);
        }
        line();
        add(LEAVE, "Close this icon (the fans go on)", false);
        // Without this the menu stays when one clicks elsewhere.
        SetForegroundWindow(hwnd);
        let side = if GetSystemMetrics(SM_MENUDROPALIGNMENT) != 0 { TPM_RIGHTALIGN } else { TPM_LEFTALIGN };
        let chosen = TrackPopupMenuEx(menu, TPM_RETURNCMD | TPM_BOTTOMALIGN | side, x, y, hwnd, std::ptr::null());
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(menu);
        chosen as usize
    };
    match chosen {
        OPEN => open_window(),
        PAUSE => ask(hwnd, if now.applying { Request::Pause } else { Request::Apply }),
        STOP => ask(hwnd, Request::SetFansStopped { enabled: !now.stopped }),
        FULL => {
            let percent = (!now.full_speed).then_some(100.0);
            ask(hwnd, Request::SetFixedSpeed { percent, until: FixedUntil::Seconds(FULL_SECONDS) });
        }
        START => {
            let hwnd = hwnd as isize;
            std::thread::spawn(move || {
                if let Err(e) = start_daemon() {
                    state().say.push(format!("The daemon does not start: {e}"));
                    unsafe { PostMessageW(hwnd as HWND, WM_NEWS, 0, 0) };
                }
            });
        }
        LEAVE => unsafe {
            DestroyWindow(hwnd);
        },
        _ => {}
    }
}

unsafe extern "system" fn on_message(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    static TASKBAR_CREATED: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    unsafe {
        let created = *TASKBAR_CREATED.get_or_init(|| RegisterWindowMessageW(w!("TaskbarCreated")));
        match message {
            WM_ICON => {
                let place = |v: usize| ((v & 0xffff) as i16 as i32, ((v >> 16) & 0xffff) as i16 as i32);
                match (lparam & 0xffff) as u32 {
                    NIN_SELECT | NIN_KEYSELECT | NIN_BALLOONUSERCLICK => open_window(),
                    WM_CONTEXTMENU => {
                        let (x, y) = place(wparam);
                        show_menu(hwnd, x, y);
                    }
                    _ => {}
                }
                0
            }
            WM_NEWS => {
                show_icon(hwnd);
                let waiting = std::mem::take(&mut state().say);
                waiting.iter().for_each(|text| say(hwnd, text));
                0
            }
            // Another scaling needs another size.
            WM_DISPLAYCHANGE | WM_DPICHANGED | WM_SETTINGCHANGE => {
                show_icon(hwnd);
                0
            }
            WM_TIMER => {
                KillTimer(hwnd, AGAIN);
                show_icon(hwnd);
                0
            }
            WM_DESTROY => {
                Shell_NotifyIconW(NIM_DELETE, &icon_data(hwnd));
                PostQuitMessage(0);
                0
            }
            m if m == created => {
                show_icon(hwnd);
                0
            }
            _ => DefWindowProcW(hwnd, message, wparam, lparam),
        }
    }
}
