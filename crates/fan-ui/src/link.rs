//! The connections to the daemon: one waits for the next state, the other
//! carries the commands, so that neither waits for the other.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use fan_core::client::Client;
use fan_core::proto::{Ack, Inventory, JournalReply, ProfileReply, Recent, Request, Status};

use crate::app::News;

enum Order {
    Ask(Request),
    #[cfg_attr(not(windows), allow(dead_code))]
    StartDaemon,
}

pub struct Link {
    commands: Sender<Order>,
    /// A view shows every sensor's reading: ask for them with each state.
    pub fresh: Arc<AtomicBool>,
}

/// The pauses between two tries to reach the daemon. The first ones are short:
/// a daemon that was started a moment ago is there in a moment.
const PAUSES_MS: [u64; 5] = [30, 60, 120, 300, 700];

/// How old the list of sensors and fans may get while nobody looks at it.
const INVENTORY_LIFE: Duration = Duration::from_secs(10);

impl Link {
    pub fn start(tell: impl Fn(News) + Send + Clone + 'static) -> Self {
        let (commands, waiting) = channel::<Order>();
        let fresh = Arc::new(AtomicBool::new(false));
        let (theirs, also) = (Arc::clone(&fresh), tell.clone());
        std::thread::spawn(move || {
            let mut tries = 0;
            loop {
                let Err(e) = follow(&tell, &theirs, &mut tries);
                tell(News::Down { why: explain(&e), orphaned: fan_core::client::fans_are_orphaned() });
                std::thread::sleep(Duration::from_millis(PAUSES_MS[tries.min(PAUSES_MS.len() - 1)]));
                tries += 1;
            }
        });
        std::thread::spawn(move || {
            let mut line: Option<Client> = None;
            for order in waiting {
                match order {
                    Order::Ask(request) => {
                        let ack = carry(&mut line, &request).unwrap_or_else(|_| Ack::failed("the daemon does not answer"));
                        also(News::Ack(Box::new(request), ack));
                    }
                    Order::StartDaemon =>
                    {
                        #[cfg(windows)]
                        if let Err(e) = fan_core::client::start_daemon() {
                            also(News::Trouble(format!("The daemon does not start: {e}")));
                        }
                    }
                }
            }
        });
        Self { commands, fresh }
    }

    pub fn send(&self, request: Request) {
        let _ = self.commands.send(Order::Ask(request));
    }

    pub fn start_daemon(&self) {
        let _ = self.commands.send(Order::StartDaemon);
    }
}

fn explain(e: &io::Error) -> String {
    match e.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => "The daemon is not running".into(),
        io::ErrorKind::PermissionDenied => "No permission to talk to the daemon".into(),
        _ => "The daemon has stopped".into(),
    }
}

/// The connection of the last command may be dead by now; a new one tells.
fn carry(line: &mut Option<Client>, request: &Request) -> io::Result<Ack> {
    if let Some(ack) = line.as_mut().and_then(|c| c.ask(request).ok()) {
        return Ok(ack);
    }
    *line = None;
    line.insert(Client::connect()?).ask(request)
}

/// `tries` starts anew with every daemon that answers.
fn follow(tell: &impl Fn(News), fresh: &AtomicBool, tries: &mut usize) -> io::Result<std::convert::Infallible> {
    let mut c = Client::connect()?;
    let i: Inventory = c.ask(&Request::Inventory)?;
    let mut asked = Instant::now();
    let p: ProfileReply = c.ask(&Request::Profile)?;
    let mut revision = p.revision;
    let first: Status = c.ask(&Request::Status { after: None })?;
    *tries = 0;
    let mut tick = first.tick;
    tell(News::Inventory(Box::new(i)));
    tell(News::Profile(Box::new(p)));
    tell(News::Status(Box::new(first)));
    let recent: Recent = c.ask(&Request::Recent { from: 0.0 })?;
    tell(News::Recent(Box::new(recent)));
    let mut read = 0;
    loop {
        let s: Status = c.ask(&Request::Status { after: (read > 0).then_some(tick) })?;
        tick = s.tick;
        if s.profile_revision != revision {
            revision = s.profile_revision;
            tell(News::Profile(Box::new(c.ask(&Request::Profile)?)));
        }
        if s.journal != read {
            let j: JournalReply = c.ask(&Request::Journal { after: read })?;
            let first = read == 0;
            read = s.journal;
            tell(News::Journal { events: j.events, all: first });
        }
        if asked.elapsed() > INVENTORY_LIFE || fresh.load(Ordering::Relaxed) {
            asked = Instant::now();
            tell(News::Inventory(Box::new(c.ask(&Request::Inventory)?)));
        }
        tell(News::Status(Box::new(s)));
    }
}
