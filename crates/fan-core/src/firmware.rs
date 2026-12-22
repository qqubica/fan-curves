//! What the BIOS had in the fan headers, written down for as long as this
//! program drives them.
//!
//! The chip keeps the last duty for ever. After a crash it holds OUR last one,
//! and without this record the next start would take that for the firmware's and
//! "give back" a frozen fan. The file goes away with the last header that went
//! back. So it says something without a daemon too: while it is there and
//! nobody runs, the fans stand at a speed that nobody watches ([`orphaned`]).
#![cfg(windows)]

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// What one header had before this program touched it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Saved {
    pub mode_bit: u8,
    pub command: u8,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Record {
    /// The number of the boot that this belongs to: each one sets the headers
    /// anew. A time would not do, because a clock can be corrected.
    boot: u32,
    headers: BTreeMap<usize, Saved>,
    #[serde(skip)]
    path: Option<PathBuf>,
    /// Differs from the file.
    #[serde(skip)]
    changed: bool,
}

/// Windows counts its boots, and shows every process the number.
fn boot_number() -> u32 {
    /// `KUSER_SHARED_DATA` is mapped at this address in every process, and its
    /// layout is fixed: programs read it since Windows NT.
    const BOOT_ID: usize = 0x7FFE_0000 + 0x2C4;
    unsafe { std::ptr::read_volatile(BOOT_ID as *const u32) }
}

impl Record {
    pub fn path_in(config: &Path) -> PathBuf {
        config.join("firmware.json")
    }

    /// The record of this boot; an empty one when there is none.
    pub fn load(path: &Path) -> Self {
        let boot = boot_number();
        let old: Option<Self> = std::fs::read(path).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok());
        let mut me = old.filter(|r| r.boot == boot).unwrap_or_default();
        me.boot = boot;
        me.path = Some(path.to_path_buf());
        me
    }

    pub fn headers(&self) -> impl Iterator<Item = (usize, Saved)> + '_ {
        self.headers.iter().map(|(i, s)| (*i, *s))
    }

    pub fn get(&self, header: usize) -> Option<Saved> {
        self.headers.get(&header).copied()
    }

    pub fn is_empty(&self) -> bool {
        self.headers.is_empty()
    }

    pub fn remember(&mut self, header: usize, saved: Saved) {
        self.headers.insert(header, saved);
        self.changed = true;
    }

    /// The firmware has this header back, so the chip is the record again.
    pub fn forget(&mut self, header: usize) {
        self.changed |= self.headers.remove(&header).is_some();
    }

    /// Bring the file up to date. After an error the next call tries again.
    pub fn save(&mut self) -> io::Result<()> {
        let Some(path) = self.path.as_ref().filter(|_| self.changed) else { return Ok(()) };
        if self.headers.is_empty() {
            match std::fs::remove_file(path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        } else {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(path, serde_json::to_vec(self)?)?;
        }
        self.changed = false;
        Ok(())
    }
}

/// Whether fans stand at the last speed that a daemon gave them. Asked when no
/// daemon answers: then nobody is in charge of them.
pub fn orphaned(config: &Path) -> bool {
    !Record::load(&Record::path_in(config)).is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_record_lives_as_long_as_its_headers_and_its_boot() {
        let dir = std::env::temp_dir().join(format!("fan-curves-record-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = Record::path_in(&dir);
        let saved = Saved { mode_bit: 1, command: 0x80 };
        let mut r = Record::load(&path);
        assert!(r.is_empty() && !orphaned(&dir));
        r.remember(0, saved);
        r.remember(3, saved);
        r.save().unwrap();
        assert!(orphaned(&dir));
        let mut r = Record::load(&path);
        assert_eq!(r.headers().collect::<Vec<_>>(), [(0, saved), (3, saved)]);
        r.forget(0);
        r.save().unwrap();
        assert_eq!(Record::load(&path).get(0), None);

        // The next boot set the headers anew.
        let mut text: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        text["boot"] = (boot_number().wrapping_sub(1)).into();
        std::fs::write(&path, text.to_string()).unwrap();
        assert!(!orphaned(&dir));

        r.forget(3);
        r.save().unwrap();
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_record_that_cannot_be_written_is_tried_again() {
        let dir = std::env::temp_dir().join(format!("fan-curves-record-full-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("firmware.json");
        std::fs::create_dir(&path).unwrap(); // a folder of that name is in the way
        let mut r = Record::load(&path);
        r.remember(0, Saved { mode_bit: 0, command: 1 });
        assert!(r.save().is_err());
        std::fs::remove_dir(&path).unwrap();
        r.save().unwrap();
        assert!(!Record::load(&path).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
