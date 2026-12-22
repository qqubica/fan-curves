//! The window itself: a frame of our own, the messages it lives on, and a loop
//! that sleeps until something happens.
//!
//! A picture is drawn when there is news from the daemon (about once a
//! second), when a hand does something, and for a moment after that while
//! something moves. Otherwise the process does nothing at all.

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};
use std::sync::OnceLock;
use std::time::Instant;

use windows::core::{w, Result, BOOL, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Controls::{MARGINS, WM_MOUSELEAVE};
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use super::canvas::Canvas;
use super::unix_now;
use crate::app::{App, News};
use crate::link::Link;
use crate::paint::{pt, Point};
use crate::theme;
use crate::ui::{Cursor, Input, Key, Memory, Ui};
use crate::view::{self, Ask};
use crate::work::Worker;

/// Something from another thread waits in the channel.
const WM_NEWS: u32 = WM_APP + 1;
/// Not faster than this, however fast the mouse reports.
const FRAME_SECONDS: f64 = 1.0 / 120.0;

struct Window {
    hwnd: HWND,
    canvas: Canvas,
    memory: Memory,
    app: App,
    link: Link,
    worker: Worker,
    news: Receiver<News>,
    input: Input,
    mouse: Option<Point>,
    /// Halves of a character that arrive one by one.
    half: Option<u16>,
    /// The next character is not text.
    skip: bool,
    scale: f32,
    /// The mode that the window has the size for.
    developer: bool,
    cursor: Cursor,
    tracking: bool,
    start: Instant,
    last: f64,
    /// When to draw again, in seconds since the start.
    due: Option<f64>,
    place: Option<PathBuf>,
}

/// What must happen after a step, when nothing is borrowed any more: these
/// calls send messages back to this window.
#[derive(Default)]
struct After {
    fit: bool,
    ask: Option<Ask>,
}

thread_local! {
    static WINDOW: RefCell<Option<Window>> = const { RefCell::new(None) };
}

/// Run something on the window, unless it is busy with an outer message.
fn with<R>(act: impl FnOnce(&mut Window) -> R) -> Option<R> {
    WINDOW.with(|w| w.try_borrow_mut().ok().and_then(|mut w| w.as_mut().map(act)))
}

impl Window {
    fn seconds(&self) -> f64 {
        self.start.elapsed().as_secs_f64()
    }

    fn draw_soon(&mut self) {
        let at = self.last + FRAME_SECONDS;
        self.due = Some(self.due.map_or(at, |d| d.min(at)));
    }

    fn step(&mut self) -> After {
        self.app.now = unix_now();
        while let Ok(n) = self.news.try_recv() {
            self.app.hear(n);
        }
        self.last = self.seconds();
        self.due = None;
        if unsafe { IsIconic(self.hwnd) }.as_bool() {
            self.input = Input::default();
            self.memory.let_go();
            self.app.drop_draft();
            return After::default();
        }
        let down = |k: VIRTUAL_KEY| unsafe { GetKeyState(i32::from(k.0)) } < 0;
        let input = Input {
            mouse: self.mouse,
            shift: down(VK_SHIFT),
            ctrl: down(VK_CONTROL),
            now: self.last,
            ..std::mem::take(&mut self.input)
        };
        let (w, h) = view::size(self.app.developer);
        self.canvas.resize((w * self.scale).round() as i32, (h * self.scale).round() as i32, self.scale);
        self.canvas.begin(theme::CANVAS);
        let mut ui = Ui::new(&mut self.canvas, &input, &mut self.memory);
        let ask = view::window(&mut ui, &mut self.app);
        let (cursor, again) = (ui.cursor, ui.again);
        self.canvas.end();
        self.app.plan();
        let watched = std::mem::take(&mut self.app.wants_inventory);
        self.link.fresh.store(watched, std::sync::atomic::Ordering::Relaxed);
        self.app.outbox.drain(..).for_each(|r| self.link.send(r));
        if std::mem::take(&mut self.app.start_daemon) {
            self.link.start_daemon();
        }
        self.app.jobs.drain(..).for_each(|j| self.worker.ask(j));
        self.due = again.map(|s| self.last + s.max(FRAME_SECONDS));
        if self.cursor != cursor {
            self.cursor = cursor;
            if self.mouse.is_some() {
                set_cursor(cursor);
            }
        }
        let fit = self.developer != self.app.developer;
        self.developer = self.app.developer;
        if !fit {
            self.show();
        }
        After { fit, ask }
    }

    fn show(&self) {
        unsafe {
            let dc = GetDC(Some(self.hwnd));
            let mut r = RECT::default();
            let _ = GetClientRect(self.hwnd, &mut r);
            self.canvas.show(dc, r);
            ReleaseDC(Some(self.hwnd), dc);
        }
    }
}

fn set_cursor(cursor: Cursor) {
    let name = match cursor {
        Cursor::Arrow => IDC_ARROW,
        Cursor::Hand => IDC_HAND,
        Cursor::Move => IDC_SIZEALL,
        Cursor::Cross => IDC_CROSS,
        Cursor::Text => IDC_IBEAM,
    };
    unsafe {
        if let Ok(c) = LoadCursorW(None, name) {
            SetCursor(Some(c));
        }
    }
}

/// One step, and what follows from it.
fn step(hwnd: HWND) {
    let Some(after) = with(Window::step) else { return };
    if after.fit {
        fit(hwnd);
        with(|w| {
            w.step();
        });
    }
    unsafe {
        match after.ask {
            Some(Ask::Close) => drop(PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0))),
            Some(Ask::Minimize) => drop(ShowWindow(hwnd, SW_MINIMIZE)),
            None => {}
        }
    }
}

/// Give the window the size of its mode, and keep it on the screen.
fn fit(hwnd: HWND) {
    let Some((scale, developer)) = with(|w| (w.scale, w.developer)) else { return };
    let (w, h) = view::size(developer);
    let (w, h) = ((w * scale).round() as i32, (h * scale).round() as i32);
    unsafe {
        let mut r = RECT::default();
        let _ = GetWindowRect(hwnd, &mut r);
        let (x, y) = on_screen(r.left, r.top, w, h);
        let _ = SetWindowPos(hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOCOPYBITS);
    }
}

/// The nearest place where the whole window can be seen.
fn on_screen(x: i32, y: i32, w: i32, h: i32) -> (i32, i32) {
    unsafe {
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let r = RECT { left: x, top: y, right: x + w, bottom: y + h };
        let _ = GetMonitorInfoW(MonitorFromRect(&r, MONITOR_DEFAULTTONEAREST), &mut info);
        let a = info.rcWork;
        (x.min(a.right - w).max(a.left), y.min(a.bottom - h).max(a.top))
    }
}

fn key(code: VIRTUAL_KEY) -> Option<Key> {
    let down = |k: VIRTUAL_KEY| unsafe { GetKeyState(i32::from(k.0)) } < 0;
    // AltGr counts as Ctrl and Alt: AltGr+A is an "ą", and AltGr+Z a "ż".
    let ctrl = down(VK_CONTROL) && !down(VK_MENU);
    let shift = down(VK_SHIFT);
    Some(match code {
        VK_TAB => Key::Tab,
        VK_RETURN => Key::Enter,
        VK_SPACE => Key::Space,
        VK_ESCAPE => Key::Escape,
        VK_LEFT => Key::Left,
        VK_RIGHT => Key::Right,
        VK_UP => Key::Up,
        VK_DOWN => Key::Down,
        VK_HOME => Key::Home,
        VK_END => Key::End,
        VK_DELETE => Key::Delete,
        VK_BACK => Key::Backspace,
        VK_Z if ctrl && shift => Key::Redo,
        VK_Z if ctrl => Key::Undo,
        VK_Y if ctrl => Key::Redo,
        VK_A if ctrl => Key::SelectAll,
        _ => return None,
    })
}

extern "system" fn on_message(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let place = |scale: f32| {
        let (x, y) = ((lparam.0 & 0xffff) as i16, ((lparam.0 >> 16) & 0xffff) as i16);
        pt(f32::from(x) / scale, f32::from(y) / scale)
    };
    // Each of these is a step of its own, so that no press is ever lost
    // between two pictures.
    let hand = |change: &dyn Fn(&mut Input)| {
        with(|w| {
            w.mouse = Some(place(w.scale));
            change(&mut w.input);
        });
        step(hwnd);
        LRESULT(0)
    };
    unsafe {
        match message {
            // The whole window is ours; there is no frame around it.
            WM_NCCALCSIZE => LRESULT(0),
            WM_NCACTIVATE => DefWindowProcW(hwnd, message, wparam, LPARAM(-1)),
            WM_NCHITTEST => {
                let mut p = POINT { x: (lparam.0 & 0xffff) as i16 as i32, y: ((lparam.0 >> 16) & 0xffff) as i16 as i32 };
                let _ = ScreenToClient(hwnd, &mut p);
                let handle = with(|w| view::is_handle(pt(p.x as f32 / w.scale, p.y as f32 / w.scale), w.developer));
                LRESULT(if handle == Some(true) { HTCAPTION } else { HTCLIENT } as isize)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(hwnd, &mut ps);
                with(|w| w.canvas.show(dc, ps.rcPaint));
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            }
            WM_SETCURSOR if (lparam.0 & 0xffff) as u32 == HTCLIENT => {
                with(|w| set_cursor(w.cursor));
                LRESULT(1)
            }
            WM_MOUSEMOVE => {
                with(|w| {
                    w.mouse = Some(place(w.scale));
                    w.draw_soon();
                    if !w.tracking {
                        let mut t = TRACKMOUSEEVENT {
                            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        w.tracking = TrackMouseEvent(&mut t).is_ok();
                    }
                });
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                with(|w| {
                    w.tracking = false;
                    // What the hand holds follows it outside too.
                    if !w.memory.is_holding() {
                        w.mouse = None;
                        w.draw_soon();
                    }
                });
                LRESULT(0)
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                SetCapture(hwnd);
                hand(&|i| {
                    i.pressed = true;
                    i.double = message == WM_LBUTTONDBLCLK;
                })
            }
            WM_LBUTTONUP => {
                let r = hand(&|i| i.released = true);
                let _ = ReleaseCapture();
                r
            }
            WM_CAPTURECHANGED => {
                // Something took the mouse away in the middle of a drag.
                if with(|w| w.memory.is_holding()) == Some(true) {
                    with(|w| w.input.released = true);
                    step(hwnd);
                }
                LRESULT(0)
            }
            WM_RBUTTONDOWN => hand(&|i| i.right_pressed = true),
            WM_MOUSEWHEEL => {
                let notches = f32::from((wparam.0 >> 16) as i16) / WHEEL_DELTA as f32;
                with(|w| {
                    w.input.wheel += notches;
                    w.draw_soon();
                });
                LRESULT(0)
            }
            WM_KEYDOWN => match key(VIRTUAL_KEY(wparam.0 as u16)) {
                Some(k) => {
                    let typing = with(|w| {
                        w.input.keys.push(k);
                        w.memory.is_typing()
                    });
                    step(hwnd);
                    // A key that has opened a text field comes once more as a
                    // character, which does not belong into the text.
                    with(|w| w.skip = typing == Some(false) && w.memory.is_typing());
                    LRESULT(0)
                }
                None => DefWindowProcW(hwnd, message, wparam, lparam),
            },
            WM_CHAR => {
                let unit = wparam.0 as u16;
                let whole = with(|w| {
                    if std::mem::take(&mut w.skip) {
                        return false;
                    }
                    let units = match w.half.take() {
                        Some(first) => vec![first, unit],
                        None if (0xD800..0xDC00).contains(&unit) => {
                            w.half = Some(unit);
                            return false;
                        }
                        None => vec![unit],
                    };
                    w.input.typed.push_str(&String::from_utf16_lossy(&units));
                    true
                });
                if whole == Some(true) {
                    step(hwnd);
                }
                LRESULT(0)
            }
            WM_NEWS => {
                // While the window is being moved, Windows runs a loop of its
                // own and ours stands still; so the news draws by itself then.
                let late = with(|w| {
                    w.draw_soon();
                    w.seconds() - w.last > 0.25
                });
                if late == Some(true) {
                    step(hwnd);
                }
                LRESULT(0)
            }
            WM_DPICHANGED => {
                let r = &*(lparam.0 as *const RECT);
                with(|w| w.scale = (wparam.0 & 0xffff) as f32 / 96.0);
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                fit(hwnd);
                step(hwnd);
                LRESULT(0)
            }
            WM_SIZE | WM_DISPLAYCHANGE | WM_THEMECHANGED => {
                with(Window::draw_soon);
                LRESULT(0)
            }
            WM_CLOSE => {
                remember_place(hwnd);
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, message, wparam, lparam),
        }
    }
}

/// Where the window was, and in which mode.
fn remember_place(hwnd: HWND) {
    let Some((Some(path), developer)) = with(|w| (w.place.clone(), w.developer)) else { return };
    let mut p = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
    if unsafe { GetWindowPlacement(hwnd, &mut p) }.is_ok() {
        // This rectangle counts from the work area, the others from the screen.
        let mut r = RECT::default();
        let shown = unsafe { !IsIconic(hwnd).as_bool() && GetWindowRect(hwnd, &mut r).is_ok() };
        let r = if shown { r } else { p.rcNormalPosition };
        let text = serde_json::json!({ "x": r.left, "y": r.top, "developer": developer }).to_string();
        let _ = std::fs::write(path, text);
    }
}

fn recall_place(path: &Option<PathBuf>) -> Option<(i32, i32, bool)> {
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(path.as_ref()?).ok()?).ok()?;
    Some((v["x"].as_i64()? as i32, v["y"].as_i64()? as i32, v["developer"].as_bool()?))
}

/// One window per daemon. A second start shows the first one and ends.
fn is_second(class: &HSTRING) -> bool {
    unsafe {
        // Held until the process ends.
        let Ok(_lock) = CreateMutexW(None, false, &HSTRING::from(format!("Local\\{class}"))) else { return false };
        if GetLastError() != ERROR_ALREADY_EXISTS {
            return false;
        }
        for _ in 0..40 {
            if let Ok(first) = FindWindowW(class, None) {
                if IsIconic(first).as_bool() {
                    let _ = ShowWindow(first, SW_RESTORE);
                }
                let _ = SetForegroundWindow(first);
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        true
    }
}

static WAKE: OnceLock<isize> = OnceLock::new();

/// Opens the window and runs until it is closed. `place` is the file that
/// remembers where it was.
pub fn run(place: Option<PathBuf>) -> Result<()> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let class = HSTRING::from(format!("FanCurves {}", fan_core::ipc_socket_name()));
        if is_second(&class) {
            return Ok(());
        }
        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        let icon = LoadIconW(Some(instance), PCWSTR(1 as _)).unwrap_or_default();
        RegisterClassW(&WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(on_message),
            hInstance: instance,
            hIcon: icon,
            lpszClassName: PCWSTR(class.as_ptr()),
            ..Default::default()
        });
        let known = recall_place(&place);
        let developer = known.is_none_or(|(_, _, d)| d);
        let (w, h) = view::size(developer);
        let (x, y) = known.map_or((CW_USEDEFAULT, CW_USEDEFAULT), |(x, y, _)| (x, y));
        let hwnd = CreateWindowExW(
            WS_EX_APPWINDOW,
            &class,
            w!("Fan Curves"),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX,
            x,
            y,
            w as i32,
            h as i32,
            None,
            None,
            Some(instance),
            None,
        )?;
        dress(hwnd);
        let still = SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
        let _ = SetWindowPos(hwnd, None, 0, 0, 0, 0, still | SWP_FRAMECHANGED);
        let _ = WAKE.set(hwnd.0 as isize);
        let (sender, news) = channel();
        let tell = move |n: News| {
            let _ = sender.send(n);
            if let Some(hwnd) = WAKE.get() {
                let _ = PostMessageW(Some(HWND(*hwnd as _)), WM_NEWS, WPARAM(0), LPARAM(0));
            }
        };
        let mut memory = Memory::default();
        let mut moves = BOOL(1);
        let asked = SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&raw mut moves).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        memory.still = asked.is_ok() && !moves.as_bool();
        let mut app = App::new(unix_now());
        app.developer = developer;
        let window = Window {
            hwnd,
            canvas: Canvas::new()?,
            memory,
            app,
            link: Link::start(tell.clone()),
            worker: Worker::start(tell),
            news,
            input: Input::default(),
            mouse: None,
            half: None,
            skip: false,
            scale: GetDpiForWindow(hwnd) as f32 / 96.0,
            developer,
            cursor: Cursor::Arrow,
            tracking: false,
            start: Instant::now(),
            last: 0.0,
            due: Some(0.0),
            place,
        };
        WINDOW.with(|w| *w.borrow_mut() = Some(window));
        fit(hwnd);
        // The daemon answers within milliseconds. Waiting for that is better
        // than an empty window that fills up.
        let ready = Instant::now();
        while ready.elapsed().as_millis() < 250 && with(|w| w.app.ready()) != Some(true) {
            std::thread::sleep(std::time::Duration::from_millis(10));
            step(hwnd);
        }
        step(hwnd);
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        let _ = SetForegroundWindow(hwnd);
        pump(hwnd)?;
        WINDOW.with(|w| *w.borrow_mut() = None);
        Ok(())
    }
}

/// Dark, rounded, and with the shadow that a window without a frame loses.
unsafe fn dress(hwnd: HWND) {
    let set = |what: DWMWINDOWATTRIBUTE, value: u32| unsafe {
        // Windows 10 does not know all of them, and that is fine.
        let _ = DwmSetWindowAttribute(hwnd, what, (&raw const value).cast(), 4);
    };
    set(DWMWA_USE_IMMERSIVE_DARK_MODE, 1);
    set(DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND.0 as u32);
    set(DWMWA_BORDER_COLOR, 0x002a_2524);
    let margins = MARGINS { cyTopHeight: 1, ..Default::default() };
    unsafe {
        let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
    }
}

fn pump(hwnd: HWND) -> Result<()> {
    unsafe {
        // The usual timers are as coarse as 16 ms, which one sees in a drag.
        let timer = CreateWaitableTimerExW(None, None, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS.0)
            .or_else(|_| CreateWaitableTimerExW(None, None, 0, TIMER_ALL_ACCESS.0))?;
        let mut msg = MSG::default();
        loop {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    let _ = CloseHandle(timer);
                    return Ok(());
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let left = with(|w| w.due.map(|d| d - w.seconds())).flatten();
            match left {
                Some(s) if s <= 0.0 => {
                    step(hwnd);
                    continue;
                }
                Some(s) => {
                    let due = -((s * 1e7) as i64).max(1);
                    let _ = SetWaitableTimer(timer, &due, 0, None, None, false);
                }
                None => {
                    let _ = CancelWaitableTimer(timer);
                }
            }
            MsgWaitForMultipleObjectsEx(Some(&[timer]), INFINITE, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
        }
    }
}
