//! What the daemon writes down: the history of every sensor, fan and channel
//! (`fan_core::store`), and the journal of what happened and why.

use std::path::Path;

use fan_core::backend::{HardwareBackend, SensorKind};
use fan_core::journal::{self, Event, Journal, Kind};
use fan_core::store::{col, Cell, Recorder};
use fan_core::ChannelStatus;

pub struct Record {
    store: Recorder,
    journal: Journal,
    /// Column names of the current machine and profile.
    names: Vec<String>,
    layout: (usize, usize, usize),
    before: Vec<ChannelStatus>,
    /// Said that the history cannot be written.
    told_trouble: bool,
    /// Told about every event, for the console.
    pub echo: Option<fn(&Event)>,
}

const CHANNEL_COLUMNS: [(&str, i32); 6] = [
    ("raw", col::TENTHS),
    ("avg", col::TENTHS),
    ("out", col::TENTHS),
    ("target", col::TENTHS),
    ("why", col::WHOLE),
    ("on", col::WHOLE),
];

impl Record {
    pub fn open(dir: &Path) -> Self {
        Self {
            store: Recorder::open(dir.to_path_buf()),
            journal: Journal::open(dir),
            names: Vec::new(),
            layout: (0, 0, 0),
            before: Vec::new(),
            told_trouble: false,
            echo: None,
        }
    }

    /// The profile's switch: off keeps the last minutes in memory only.
    pub fn set_on_disk(&mut self, on: bool) {
        if self.store.on_disk && !on {
            self.store.flush();
        }
        self.store.on_disk = on;
        self.journal.on_disk = on;
    }

    /// Do something that lives faster than the clock, and write what it brought
    /// once, at its end.
    pub fn in_one_go<R>(&mut self, live: impl FnOnce(&mut Self) -> R) -> R {
        self.store.hold();
        self.journal.hold();
        let out = live(self);
        self.store.release();
        self.journal.release();
        out
    }

    /// Write down one tick, and in words what it brought.
    pub fn tick<B: HardwareBackend>(&mut self, t: f64, hw: &B, channels: &[ChannelStatus]) {
        let sensors = || hw.sensors().iter().filter(|s| s.kind == SensorKind::Temp);
        let layout = (sensors().count(), hw.controls().len(), channels.len());
        if self.layout != layout {
            self.layout = layout;
            self.names = sensors()
                .map(|s| col::temp(&s.id))
                .chain(hw.controls().iter().map(|c| col::rpm(&c.id)))
                .chain((0..channels.len()).flat_map(|i| CHANNEL_COLUMNS.map(|(what, _)| col::channel(i, what))))
                .chain([col::CPU_CLOCK.to_string(), col::GPU_CLOCK.to_string()])
                .collect();
        }
        let values = sensors()
            .map(|s| (col::TENTHS, hw.read_value(&s.id)))
            .chain(hw.controls().iter().map(|c| (col::WHOLE, hw.read_control_rpm(&c.id))))
            .chain(channels.iter().flat_map(|c| {
                let cells = [
                    c.raw_temp,
                    Some(c.effective_temp),
                    Some(c.output_percent),
                    Some(c.target_percent),
                    Some(c.reason.code().into()),
                    Some(f64::from(u8::from(c.in_charge))),
                ];
                CHANNEL_COLUMNS.into_iter().zip(cells).map(|((_, scale), v)| (scale, v))
            }))
            .chain([(col::MILLI, hw.cpu_clock_ghz()), (col::MILLI, hw.gpu_clock_ghz())]);
        let cells: Vec<Cell> = self.names.iter().zip(values).map(|(name, (scale, v))| (name.as_str(), scale, v)).collect();
        self.store.push(t, &cells);
        if self.store.trouble().is_some() != self.told_trouble {
            self.told_trouble = !self.told_trouble;
            match self.store.trouble().map(str::to_string) {
                Some(why) => self.event(t, Kind::Fault, format!("the history cannot be written: {why}")),
                None => self.event(t, Kind::System, "the history is written again"),
            }
        }

        for (i, now) in channels.iter().enumerate() {
            for e in journal::changes(t, self.before.get(i), now) {
                self.add(e);
            }
        }
        self.before = channels.to_vec();
    }

    pub fn add(&mut self, e: Event) {
        if let Some(echo) = self.echo {
            echo(&e);
        }
        self.journal.add(e);
    }

    pub fn event(&mut self, t: f64, kind: Kind, text: impl Into<String>) {
        self.add(Event { t, kind, channel: None, text: text.into() });
    }

    pub fn store(&self) -> &Recorder {
        &self.store
    }

    pub fn journal(&self) -> &Journal {
        &self.journal
    }

    pub fn flush(&mut self) {
        self.store.flush();
    }

    pub fn clear_history(&mut self) {
        self.store.clear();
    }
}
