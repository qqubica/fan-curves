//! The dialog: one window of Windows itself (a task dialog) that goes from page
//! to page.

use std::cell::RefCell;
use std::os::windows::ffi::OsStrExt;
use std::sync::mpsc::{channel, Receiver};

use windows_sys::core::{w, HRESULT};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::*;
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::install::{self, Outcome};

/// A second start of this program, with administrator rights: goes to work at
/// once. The folder after it says for whom.
const INSTALL_FOR: &str = "--install-for";

const CLOSE: i32 = IDCANCEL;
const INSTALL: i32 = 101;
const GET_PAWNIO: i32 = 102;
const OPEN_WINDOW: i32 = 103;

const SUPPORT: &str = "https://github.com/qqubica/fan-curves#hardware-support";
const REMOVE: &str = "https://github.com/qqubica/fan-curves#install-windows";
const LICENSE: &str = "https://github.com/qqubica/fan-curves/blob/main/LICENSE";

#[derive(Clone, Copy, PartialEq)]
enum Step {
    /// Nothing runs, and a click decides what comes next.
    Asking,
    /// Goes on by itself when PawnIO is there.
    WaitingForPawnio,
    /// Cannot be closed.
    Working,
}

struct Setup {
    step: Step,
    outcome: Option<Receiver<Outcome>>,
}

thread_local! {
    /// Borrowed only for a moment: a message to the dialog comes back into on_event.
    static SETUP: RefCell<Setup> = const { RefCell::new(Setup { step: Step::Asking, outcome: None }) };
}

struct Page {
    step: Step,
    title: String,
    text: String,
    footer: String,
    /// The first one is the default.
    buttons: Vec<(i32, &'static str)>,
}

fn welcome() -> Page {
    Page {
        step: Step::Asking,
        title: format!("Install Fan Curves {}", env!("CARGO_PKG_VERSION")),
        text: "Your fans stand still at idle, ignore short temperature spikes, and get faster only when the heat stays.\n\n\
               Before you go on, close every other program that controls fans. Two at the same time work against each \
               other. This is also true for Fan Curves 0.3.1 or older: turn off its start with Windows and exit it.\n\n\
               If a newer Fan Curves is installed, it is updated and keeps your settings."
            .into(),
        footer: format!(
            "Needs a motherboard with a Nuvoton NCT6686D fan chip. <a href=\"{SUPPORT}\">Hardware support</a>  \u{b7}  \
             <a href=\"{LICENSE}\">MIT license</a>"
        ),
        buttons: vec![(INSTALL, "Install"), (CLOSE, "Cancel")],
    }
}

fn pawnio_first() -> Page {
    Page {
        step: Step::WaitingForPawnio,
        title: "Install PawnIO first".into(),
        text: "Fan Curves reads and drives the fan chip through PawnIO, a free signed driver. It is not on this PC yet.\n\n\
               Get it from pawnio.eu and install it. This setup goes on by itself as soon as it is there."
            .into(),
        footer: String::new(),
        buttons: vec![(GET_PAWNIO, "Open pawnio.eu"), (CLOSE, "Cancel")],
    }
}

fn working() -> Page {
    Page {
        step: Step::Working,
        title: "Installing Fan Curves".into(),
        text:
            "After the start, the setup watches whether every fan really does what its curve asks. This can take a minute."
                .into(),
        footer: String::new(),
        buttons: vec![(CLOSE, "Cancel")],
    }
}

fn done() -> Page {
    Page {
        step: Step::Asking,
        title: "Fan Curves drives your fans".into(),
        text: "It starts with Windows from now on. A click on its icon beside the clock opens the window.\n\n\
               Windows 11 puts a new icon behind the small arrow. Drag it onto the taskbar to keep it in sight."
            .into(),
        footer: String::new(),
        buttons: vec![(OPEN_WINDOW, "Open Fan Curves"), (CLOSE, "Close")],
    }
}

fn failed(why: &str) -> Page {
    Page {
        step: Step::Asking,
        title: "The installation did not succeed".into(),
        text: why.into(),
        footer: format!(
            "Is the fan chip of this PC supported? <a href=\"{SUPPORT}\">Hardware support</a>  \u{b7}  \
             <a href=\"{REMOVE}\">Remove Fan Curves</a>"
        ),
        buttons: vec![(CLOSE, "Close")],
    }
}

/// Nothing was done, and the reason has nothing to do with the hardware.
fn stopped(title: &str, why: &str) -> Page {
    Page {
        step: Step::Asking,
        title: title.into(),
        text: why.into(),
        footer: String::new(),
        buttons: vec![(CLOSE, "Close")],
    }
}

pub fn run() {
    let mut args = std::env::args_os().skip(1);
    let first = if crate::payload::FILES.is_empty() {
        stopped("This setup is empty", "It was built without the programs. windows/package.ps1 makes the real one.")
    } else if args.next().is_some_and(|a| a == INSTALL_FOR) {
        if args.next().is_some_and(|home| home == install::home()) {
            start_work();
            working()
        } else {
            stopped(
                "This is another Windows account",
                "Fan Curves is installed for the account that gives the administrator rights, and you gave those of \
                 another one. Sign in to Windows with an administrator account and start the setup there. \
                 Nothing was changed.",
            )
        }
    } else {
        welcome()
    };
    unsafe { TaskDialogIndirect(show(first), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()) };
}

fn start_work() {
    let (tell, outcome) = channel();
    SETUP.with_borrow_mut(|s| s.outcome = Some(outcome));
    std::thread::spawn(move || {
        let _ = tell.send(install::run());
    });
}

fn wide(text: &str) -> *const u16 {
    let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
    text.leak().as_ptr()
}

/// The page as Windows wants it. It is never freed: there are at most a handful
/// in the life of this program, and the dialog reads them when it likes.
fn show(page: Page) -> *const TASKDIALOGCONFIG {
    SETUP.with_borrow_mut(|s| s.step = page.step);
    let buttons: Vec<TASKDIALOG_BUTTON> =
        page.buttons.iter().map(|(id, text)| TASKDIALOG_BUTTON { nButtonID: *id, pszButtonText: wide(text) }).collect();
    let mut flags = TDF_ENABLE_HYPERLINKS | TDF_USE_HICON_MAIN | TDF_CALLBACK_TIMER;
    match page.step {
        Step::Working => flags |= TDF_SHOW_MARQUEE_PROGRESS_BAR,
        Step::Asking | Step::WaitingForPawnio => flags |= TDF_ALLOW_DIALOG_CANCELLATION,
    }
    unsafe {
        let instance = GetModuleHandleW(std::ptr::null());
        let mut config: TASKDIALOGCONFIG = std::mem::zeroed();
        config.cbSize = size_of::<TASKDIALOGCONFIG>() as u32;
        config.hInstance = instance;
        config.dwFlags = flags;
        config.pszWindowTitle = w!("Fan Curves Setup");
        config.Anonymous1.hMainIcon = LoadIconW(instance, 1 as _);
        config.pszMainInstruction = wide(&page.title);
        config.pszContent = wide(&page.text);
        config.cButtons = buttons.len() as u32;
        config.pButtons = buttons.leak().as_ptr();
        config.nDefaultButton = page.buttons[0].0;
        if !page.footer.is_empty() {
            config.pszFooter = wide(&page.footer);
        }
        config.pfCallback = Some(on_event);
        config.cxWidth = 260; // in dialog units, the same for every page
        Box::leak(Box::new(config))
    }
}

fn go_to(hwnd: HWND, page: Page) {
    unsafe { SendMessageW(hwnd, TDM_NAVIGATE_PAGE as u32, 0, show(page) as isize) };
}

fn install_now(hwnd: HWND) {
    start_work();
    go_to(hwnd, working());
}

/// Starts this program again with administrator rights and leaves the rest to
/// it. Windows asks the person.
fn hand_over(hwnd: HWND) {
    let Ok(program) = std::env::current_exe() else { return };
    let program: Vec<u16> = program.as_os_str().encode_wide().chain([0]).collect();
    let arguments = wide(&format!("{INSTALL_FOR} \"{}\"", install::home().display()));
    let started =
        unsafe { ShellExecuteW(hwnd, w!("runas"), program.as_ptr(), arguments, std::ptr::null(), SW_SHOWNORMAL) as isize };
    // Above 32 means that it runs.
    if started > 32 {
        SETUP.with_borrow_mut(|s| s.step = Step::Asking);
        unsafe { SendMessageW(hwnd, TDM_CLICK_BUTTON as u32, CLOSE as usize, 0) };
    } else {
        let why = "The first installation needs administrator rights, to register the start with Windows. \
                   Nothing was changed.";
        go_to(hwnd, stopped("Windows did not give the rights", why));
    }
}

fn on_timer(hwnd: HWND) {
    let (step, outcome) = SETUP.with_borrow_mut(|s| {
        let outcome = s.outcome.as_ref().and_then(|o| o.try_recv().ok());
        if outcome.is_some() {
            s.outcome = None;
        }
        (s.step, outcome)
    });
    match outcome {
        Some(Outcome::Installed) => go_to(hwnd, done()),
        Some(Outcome::NeedsAdministrator) => hand_over(hwnd),
        Some(Outcome::Failed(why)) => go_to(hwnd, failed(&why)),
        None if step == Step::WaitingForPawnio && install::has_pawnio() => install_now(hwnd),
        None => {}
    }
}

/// True when the dialog closes.
fn on_click(hwnd: HWND, button: i32) -> bool {
    if SETUP.with_borrow(|s| s.step) == Step::Working {
        return false;
    }
    match button {
        INSTALL if install::has_pawnio() => install_now(hwnd),
        INSTALL => go_to(hwnd, pawnio_first()),
        GET_PAWNIO => install::open("https://pawnio.eu"),
        OPEN_WINDOW => {
            install::open(&install::home().join(r"Programs\FanCurvesRust\fan-ui.exe").to_string_lossy());
            return true;
        }
        _ => return true,
    }
    false
}

unsafe extern "system" fn on_event(hwnd: HWND, event: i32, wparam: WPARAM, lparam: LPARAM, _: isize) -> HRESULT {
    match event {
        TDN_CREATED | TDN_NAVIGATED => {
            // The dialog has no icon of its own in its title bar and the taskbar.
            let icon = LoadIconW(GetModuleHandleW(std::ptr::null()), 1 as _);
            SendMessageW(hwnd, WM_SETICON, ICON_BIG as usize, icon as isize);
            SendMessageW(hwnd, WM_SETICON, ICON_SMALL as usize, icon as isize);
            if SETUP.with_borrow(|s| s.step) == Step::Working {
                SendMessageW(hwnd, TDM_SET_PROGRESS_BAR_MARQUEE as u32, 1, 0);
                SendMessageW(hwnd, TDM_ENABLE_BUTTON as u32, CLOSE as usize, 0);
            }
        }
        TDN_TIMER => on_timer(hwnd),
        TDN_BUTTON_CLICKED if !on_click(hwnd, wparam as i32) => return S_FALSE,
        TDN_HYPERLINK_CLICKED => {
            let link = lparam as *const u16;
            let length = (0..).take_while(|&i| *link.add(i) != 0).count();
            install::open(&String::from_utf16_lossy(std::slice::from_raw_parts(link, length)));
        }
        _ => {}
    }
    S_OK
}
