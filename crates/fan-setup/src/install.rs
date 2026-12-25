//! The work: unpack, run install.ps1, clean up. No window here.

use std::io::{Error, Result};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use windows_sys::core::w;
use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};

use crate::payload::FILES;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// install.ps1 ends with this, before it changes anything, when it has to
/// register the logon tasks and may not.
const NEEDS_ADMINISTRATOR: i32 = 5;
/// Stands before the reason of a failure in the output of the script.
const FAILED: &str = "fan-setup:failed";

pub enum Outcome {
    Installed,
    NeedsAdministrator,
    Failed(String),
}

pub fn run() -> Outcome {
    let folder = std::env::temp_dir().join(format!("FanCurves-Setup-{}", std::process::id()));
    let outcome = unpack(&folder).and_then(|()| run_script(&folder));
    let _ = std::fs::remove_dir_all(&folder);
    outcome.unwrap_or_else(|e| Outcome::Failed(e.to_string()))
}

fn unpack(folder: &Path) -> Result<()> {
    // An error when it is there already: then somebody else made it.
    std::fs::create_dir(folder)?;
    FILES.iter().try_for_each(|(name, content)| std::fs::write(folder.join(name), content))
}

fn run_script(folder: &Path) -> Result<Outcome> {
    let script = folder.join("install.ps1").to_string_lossy().replace('\'', "''");
    let command = format!(
        "[Console]::OutputEncoding = [Text.Encoding]::UTF8; $global:LASTEXITCODE = 0; \
         try {{ & '{script}' }} catch {{ '{FAILED}'; $_.Exception.Message; exit 1 }}; exit $LASTEXITCODE"
    );
    let windows = std::env::var_os("SystemRoot").ok_or_else(|| Error::other("SystemRoot is not set"))?;
    let output = Command::new(Path::new(&windows).join(r"System32\WindowsPowerShell\v1.0\powershell.exe"))
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &command])
        .current_dir(&windows)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()?;
    let said = String::from_utf8_lossy(&output.stdout);
    Ok(match output.status.code() {
        Some(0) => Outcome::Installed,
        Some(NEEDS_ADMINISTRATOR) => Outcome::NeedsAdministrator,
        _ => {
            let why = said.split_once(FAILED).map_or(&*said, |(_, why)| why).trim();
            Outcome::Failed(if why.is_empty() { "PowerShell did not run the installer.".into() } else { why.into() })
        }
    })
}

/// The driver through which the daemon reaches the fan chip. The daemon looks
/// for the same key.
pub fn has_pawnio() -> bool {
    let key = w!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\PawnIO");
    let none = std::ptr::null_mut();
    unsafe {
        RegGetValueW(HKEY_LOCAL_MACHINE, key, w!("DisplayVersion"), RRF_RT_REG_SZ, none, none.cast(), none.cast()) == 0
    }
}

/// Whose installation this is: the programs go into this folder.
pub fn home() -> PathBuf {
    std::env::var_os("LOCALAPPDATA").unwrap_or_default().into()
}

/// Opens a page or a program through Explorer. This process can have
/// administrator rights, and neither the browser nor the window of Fan Curves
/// must get them.
pub fn open(what: &str) {
    let _ = Command::new("explorer.exe").arg(what).spawn();
}
