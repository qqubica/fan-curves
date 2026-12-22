//! The client's end of the daemon's socket, with the standard library alone:
//! a named pipe is a file, and a Unix socket is a stream. One question, one
//! answer, a line of JSON each.

use std::io::{self, BufRead, BufReader, Write};

use serde::de::DeserializeOwned;

use crate::proto::Request;

#[cfg(windows)]
type Stream = std::fs::File;
#[cfg(unix)]
type Stream = std::os::unix::net::UnixStream;

pub struct Client {
    stream: BufReader<Stream>,
}

impl Client {
    pub fn connect() -> io::Result<Self> {
        Ok(Self { stream: BufReader::new(open(&crate::ipc_socket_name())?) })
    }

    pub fn ask<R: DeserializeOwned>(&mut self, request: &Request) -> io::Result<R> {
        let answer = self.ask_line(&serde_json::to_string(request).expect("a request serializes"))?;
        serde_json::from_str(&answer).map_err(io::Error::other)
    }

    /// The same with the text of the request, as a person types it.
    pub fn ask_line(&mut self, request: &str) -> io::Result<String> {
        self.stream.get_mut().write_all(format!("{request}\n").as_bytes())?;
        let mut answer = String::new();
        if self.stream.read_line(&mut answer)? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(answer.trim_end().to_string())
    }
}

#[cfg(windows)]
fn open(name: &str) -> io::Result<Stream> {
    use std::os::windows::fs::OpenOptionsExt;
    const ERROR_PIPE_BUSY: i32 = 231;
    /// The other end may learn who we are, but not act as us: anybody can
    /// create a pipe of this name while no daemon runs.
    const SECURITY_IDENTIFICATION: u32 = 0x0001_0000;
    let mut tries = 0;
    loop {
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .security_qos_flags(SECURITY_IDENTIFICATION)
            .open(format!(r"\\.\pipe\{name}"));
        match file {
            // The server makes the next instance as soon as it has taken one.
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) && tries < 50 => {
                tries += 1;
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            other => return other,
        }
    }
}

#[cfg(target_os = "linux")]
fn open(name: &str) -> io::Result<Stream> {
    use std::os::linux::net::SocketAddrExt;
    let address = std::os::unix::net::SocketAddr::from_abstract_name(name)?;
    Stream::connect_addr(&address)
}

#[cfg(all(unix, not(target_os = "linux")))]
fn open(name: &str) -> io::Result<Stream> {
    Stream::connect(std::env::temp_dir().join(name))
}
