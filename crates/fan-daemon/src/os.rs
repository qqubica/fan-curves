//! What Windows tells the daemon: the PC goes to sleep, wakes up, shuts down,
//! or somebody pressed Ctrl+C.
//!
//! Without this a shutdown kills the process with the fans still under its
//! control, and after a sleep nobody checks whether the chip kept its set-up.
//! Both messages go to top-level windows only, so the daemon has one that
//! never shows.
#![cfg(windows)]

use std::sync::OnceLock;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// Ctrl+C or Ctrl+Break.
    Interrupt,
    /// The session or the console ends. The process is gone soon after the
    /// handler returns, so the handler must finish the work.
    SessionEnd,
    Suspend,
    Resume,
}

type Handler = Box<dyn Fn(Event) + Send + Sync>;
static HANDLER: OnceLock<Handler> = OnceLock::new();

#[repr(C)]
struct WndClassW {
    style: u32,
    wnd_proc: extern "system" fn(isize, u32, usize, isize) -> isize,
    cls_extra: i32,
    wnd_extra: i32,
    instance: isize,
    icon: isize,
    cursor: isize,
    background: isize,
    menu_name: *const u16,
    class_name: *const u16,
}

#[repr(C)]
#[derive(Default)]
struct Msg {
    hwnd: isize,
    message: u32,
    wparam: usize,
    lparam: isize,
    time: u32,
    point: [i32; 2],
}

const WM_QUERYENDSESSION: u32 = 0x0011;
const WM_ENDSESSION: u32 = 0x0016;
const WM_POWERBROADCAST: u32 = 0x0218;
const PBT_APMSUSPEND: usize = 0x4;
const PBT_APMRESUMEAUTOMATIC: usize = 0x12;
const HIGH_PRIORITY_CLASS: u32 = 0x80;
const SM_SHUTTINGDOWN: i32 = 0x2000;
const HANDLE_FLAG_INHERIT: u32 = 1;

#[link(name = "user32")]
unsafe extern "system" {
    fn RegisterClassW(class: *const WndClassW) -> u16;
    fn CreateWindowExW(
        ex_style: u32,
        class: *const u16,
        title: *const u16,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: isize,
        menu: isize,
        instance: isize,
        param: *const std::ffi::c_void,
    ) -> isize;
    fn DefWindowProcW(hwnd: isize, message: u32, wparam: usize, lparam: isize) -> isize;
    fn GetMessageW(msg: *mut Msg, hwnd: isize, min: u32, max: u32) -> i32;
    fn DispatchMessageW(msg: *const Msg) -> isize;
    fn GetSystemMetrics(index: i32) -> i32;
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetModuleHandleW(name: *const u16) -> isize;
    fn GetCurrentProcess() -> isize;
    fn SetPriorityClass(process: isize, class: u32) -> i32;
    fn SetConsoleCtrlHandler(handler: Option<extern "system" fn(u32) -> i32>, add: i32) -> i32;
    fn SetProcessShutdownParameters(level: u32, flags: u32) -> i32;
    fn GetStdHandle(which: u32) -> isize;
    fn SetHandleInformation(handle: isize, mask: u32, flags: u32) -> i32;
}

fn tell(event: Event) {
    if let Some(handler) = HANDLER.get() {
        handler(event);
    }
}

extern "system" fn on_message(hwnd: isize, message: u32, wparam: usize, lparam: isize) -> isize {
    match message {
        WM_QUERYENDSESSION => return 1,
        WM_ENDSESSION if wparam != 0 => tell(Event::SessionEnd),
        WM_POWERBROADCAST => {
            match wparam {
                PBT_APMSUSPEND => tell(Event::Suspend),
                PBT_APMRESUMEAUTOMATIC => tell(Event::Resume),
                _ => {}
            }
            return 1;
        }
        _ => return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
    0
}

extern "system" fn on_console_event(kind: u32) -> i32 {
    const CTRL_BREAK: u32 = 1;
    tell(if kind <= CTRL_BREAK { Event::Interrupt } else { Event::SessionEnd });
    1
}

/// Call `handler` for every event, on a thread of its own.
pub fn watch(handler: impl Fn(Event) + Send + Sync + 'static) {
    if HANDLER.set(Box::new(handler)).is_err() {
        return;
    }
    unsafe { SetConsoleCtrlHandler(Some(on_console_event), 1) };
    let _ = std::thread::Builder::new().name("windows events".into()).spawn(|| unsafe {
        let class: Vec<u16> = "FanCurvesDaemon\0".encode_utf16().collect();
        let instance = GetModuleHandleW(std::ptr::null());
        RegisterClassW(&WndClassW {
            style: 0,
            wnd_proc: on_message,
            cls_extra: 0,
            wnd_extra: 0,
            instance,
            icon: 0,
            cursor: 0,
            background: 0,
            menu_name: std::ptr::null(),
            class_name: class.as_ptr(),
        });
        let name = class.as_ptr();
        if CreateWindowExW(0, name, name, 0, 0, 0, 0, 0, 0, 0, instance, std::ptr::null()) == 0 {
            return;
        }
        let mut msg = Msg::default();
        while GetMessageW(&mut msg, 0, 0, 0) > 0 {
            DispatchMessageW(&msg);
        }
    });
}

/// For a process that another one looks after: it ends when that one closes
/// the pipe, and not by a Ctrl+C that both of them get.
pub fn leave_interrupts_to_the_parent() {
    extern "system" fn wait(kind: u32) -> i32 {
        if kind > 1 {
            std::thread::sleep(Duration::from_secs(5));
        }
        1
    }
    unsafe { SetConsoleCtrlHandler(Some(wait), 1) };
}

/// The engine needs a few milliseconds each second, and needs them also when
/// a build uses every core: the log of 2026-12-21 has gaps of ten seconds
/// without a single tick.
pub fn raise_priority() {
    unsafe { SetPriorityClass(GetCurrentProcess(), HIGH_PRIORITY_CLASS) };
}

/// Whether Windows ends the session right now.
pub fn session_is_ending() -> bool {
    unsafe { GetSystemMetrics(SM_SHUTTINGDOWN) != 0 }
}

/// The pipes to the parent are for this process alone. A child would inherit
/// them, and the parent could not see the end of this process while that child
/// lives on.
pub fn keep_the_pipes_to_myself() {
    const STDIN: u32 = -10i32 as u32;
    const STDOUT: u32 = -11i32 as u32;
    for which in [STDIN, STDOUT] {
        unsafe { SetHandleInformation(GetStdHandle(which), HANDLE_FLAG_INHERIT, 0) };
    }
}

/// When the session ends, Windows closes the processes one after the other.
/// The engine goes first, while the ones that it needs still run.
pub fn close_first(first: bool) {
    unsafe { SetProcessShutdownParameters(if first { 0x300 } else { 0x200 }, 0) };
}
