//! The permanent record: every temperature, every fan speed and every decision
//! of every channel, once a tick, for a month.
//!
//! One append-only file per UTC day, made of chunks of up to ten minutes. A
//! chunk stands alone: it names its columns, and it carries a checksum, so a
//! power cut costs at most the chunk that was being written. The columns hold
//! whole numbers (tenths of a degree, whole rpm, whole MHz) as differences,
//! with runs of equal values folded together. A day of 35 columns takes about
//! 1.5 MB; the text log it replaces took 12 MB for fewer facts.
//!
//! The daemon only appends, once per chunk: a resident program that writes
//! every second never lets the drive go idle. The UI reads the files itself,
//! which keeps the decoding out of the elevated process.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::ops::Range;
use std::path::{Path, PathBuf};

use crate::{clock, threads};

/// Ticks per chunk: ten minutes.
pub const CHUNK_TICKS: usize = 600;
/// Days of record that stay on disk, beside today's.
pub const KEEP_DAYS: usize = 30;

const MAGIC: [u8; 4] = *b"FCH1";
const EXTENSION: &str = "fch";
/// "No reading" in a column.
const NONE: i32 = i32::MIN;

/// Names of the columns, in one place for the writer and all readers.
pub mod col {
    /// Tenths; whole; thousandths.
    pub const TENTHS: i32 = 10;
    pub const WHOLE: i32 = 1;
    pub const MILLI: i32 = 1000;

    pub const CPU_CLOCK: &str = "c|cpu";
    pub const GPU_CLOCK: &str = "c|gpu";

    pub fn temp(sensor_id: &str) -> String {
        format!("t|{sensor_id}")
    }
    pub fn rpm(control_id: &str) -> String {
        format!("r|{control_id}")
    }
    /// `what` is raw, avg, out, target, why or on.
    pub fn channel(index: usize, what: &str) -> String {
        format!("ch|{index}|{what}")
    }
}

/// One value of a tick: column name, scale, reading.
pub type Cell<'a> = (&'a str, i32, Option<f64>);

struct Column {
    name: String,
    scale: i32,
    values: Vec<i32>,
}

/// The writing side. It owns the chunk that is not on disk yet.
pub struct Recorder {
    dir: PathBuf,
    start: f64,
    /// Tenths of a second since `start`.
    times: Vec<i32>,
    columns: Vec<Column>,
    /// Write chunks to the files; off = only the last minutes, in memory.
    pub on_disk: bool,
    /// Chunks that wait for [`release`](Self::release), by day; None = each
    /// goes to its file at once.
    held: Option<BTreeMap<i64, Vec<u8>>>,
    /// The day file this session has written to (and so has checked).
    checked: Option<i64>,
    /// Why the last chunk is lost. A full disk must never take the fans down,
    /// so the only answer to an error is to try again with the next chunk.
    trouble: Option<String>,
}

impl Recorder {
    pub fn open(dir: PathBuf) -> Self {
        let _ = fs::create_dir_all(&dir);
        Self {
            dir,
            start: 0.0,
            times: Vec::new(),
            columns: Vec::new(),
            on_disk: true,
            held: None,
            checked: None,
            trouble: None,
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Why the last chunk could not be written; None when it was.
    pub fn trouble(&self) -> Option<&str> {
        self.trouble.as_deref()
    }

    /// Record one tick. The cells must come in the same order every time;
    /// a change of columns (a new profile, a new sensor) starts a new chunk.
    pub fn push(&mut self, unix: f64, cells: &[Cell]) {
        let same = self.columns.len() == cells.len()
            && self.columns.iter().zip(cells).all(|(c, (name, scale, _))| c.name == *name && c.scale == *scale);
        // A clock that was set back, or a gap (sleep), starts a new chunk too:
        // times inside one only ever grow, by seconds.
        let last = self.times.last().map_or(self.start, |t| self.start + f64::from(*t) / 10.0);
        let steady = self.times.is_empty() || (unix > last - 0.05 && unix < last + 300.0);
        if !same || !steady {
            self.flush();
        } else if self.times.len() >= CHUNK_TICKS {
            if self.on_disk {
                self.flush();
            } else if self.times.len() >= 2 * CHUNK_TICKS {
                self.forget_oldest(CHUNK_TICKS);
            }
        }
        if self.times.is_empty() {
            self.start = unix;
            self.columns = cells
                .iter()
                .map(|(name, scale, _)| Column { name: (*name).to_string(), scale: *scale, values: Vec::new() })
                .collect();
        }
        self.times.push(((unix - self.start) * 10.0).round() as i32);
        for (column, (_, scale, value)) in self.columns.iter_mut().zip(cells) {
            column.values.push(quantize(*value, *scale));
        }
    }

    /// Without files, memory holds the last ten to twenty minutes.
    fn forget_oldest(&mut self, ticks: usize) {
        let shift = self.times[ticks];
        self.start += f64::from(shift) / 10.0;
        self.times.drain(..ticks);
        for t in &mut self.times {
            *t -= shift;
        }
        for c in &mut self.columns {
            c.values.drain(..ticks);
        }
    }

    /// Write the waiting chunk out (every ten minutes, and before the machine
    /// sleeps or the daemon ends).
    pub fn flush(&mut self) {
        if self.times.is_empty() {
            return;
        }
        if !self.on_disk {
            self.drop_waiting();
            return;
        }
        let day = day_of(self.start);
        let bytes = encode(self.start, &self.times, &self.columns);
        self.drop_waiting();
        match &mut self.held {
            Some(held) => held.entry(day).or_default().extend(bytes),
            None => self.write(day, &bytes),
        }
    }

    /// Collect the finished chunks from now on, for a stretch that is lived
    /// faster than the clock. What waits is lost in a crash, so this is
    /// nothing for a real record.
    pub fn hold(&mut self) {
        self.held.get_or_insert_default();
    }

    /// Write what was collected, one file after the other, and every later
    /// chunk at once again.
    pub fn release(&mut self) {
        for (day, bytes) in self.held.take().unwrap_or_default() {
            self.write(day, &bytes);
        }
    }

    fn write(&mut self, day: i64, bytes: &[u8]) {
        let path = day_path(&self.dir, day);
        let new_day = !path.exists();
        let written = append(&path, bytes, self.checked != Some(day));
        // After an error the file can end in half a chunk: look again then.
        self.checked = written.is_ok().then_some(day);
        self.trouble = written.err().map(|e| e.to_string());
        if new_day {
            prune(&self.dir);
        }
    }

    fn drop_waiting(&mut self) {
        self.times.clear();
        for c in &mut self.columns {
            c.values.clear();
        }
    }

    /// The ticks that are not on disk yet, for readers that want "now".
    pub fn waiting(&self) -> Series {
        let mut out = Series::default();
        if !self.times.is_empty() {
            out.append(self.start, &self.times, self.columns.iter().map(|c| (c.name.as_str(), c.scale, &c.values[..])));
        }
        out
    }

    /// Forget everything that was recorded.
    pub fn clear(&mut self) {
        self.drop_waiting();
        self.held.iter_mut().for_each(BTreeMap::clear);
        for (_, path) in day_files(&self.dir) {
            let _ = fs::remove_file(path);
        }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.release();
        self.flush();
    }
}

/// Recorded columns over one stretch of time. `NaN` is "no reading".
#[derive(Debug, Clone, Default)]
pub struct Series {
    pub t: Vec<f64>,
    names: Vec<String>,
    columns: Vec<Vec<f32>>,
}

impl Series {
    pub fn len(&self) -> usize {
        self.t.len()
    }

    pub fn is_empty(&self) -> bool {
        self.t.is_empty()
    }

    pub fn names(&self) -> &[String] {
        &self.names
    }

    pub fn column(&self, name: &str) -> Option<&[f32]> {
        self.names.iter().position(|n| n == name).map(|i| &self.columns[i][..])
    }

    /// What a channel told its fans, in percent; NaN while the BIOS had them.
    /// The columns "out" and "on" of the channel must be there.
    pub fn duty(&self, channel: usize) -> Option<Vec<f32>> {
        let out = self.column(&col::channel(channel, "out"))?;
        let Some(on) = self.column(&col::channel(channel, "on")) else { return Some(out.to_vec()) };
        Some(out.iter().zip(on).map(|(out, on)| if *on == 0.0 { f32::NAN } else { *out }).collect())
    }

    fn append<'a>(&mut self, start: f64, times: &[i32], columns: impl Iterator<Item = (&'a str, i32, &'a [i32])>) {
        let before = self.t.len();
        self.t.extend(times.iter().map(|t| start + f64::from(*t) / 10.0));
        for (name, scale, values) in columns {
            let i = self.names.iter().position(|n| n == name).unwrap_or_else(|| {
                self.names.push(name.to_string());
                self.columns.push(vec![f32::NAN; before]);
                self.names.len() - 1
            });
            let scale = scale as f32;
            self.columns[i].extend(values.iter().map(|v| if *v == NONE { f32::NAN } else { *v as f32 / scale }));
        }
        // Columns that this chunk does not have get a gap of the same length.
        let len = self.t.len();
        for c in &mut self.columns {
            c.resize(len, f32::NAN);
        }
    }

    /// Append one tick that did not come from a file.
    pub fn push(&mut self, t: f64, cells: &[(&str, f32)]) {
        let before = self.t.len();
        self.t.push(t);
        for (name, v) in cells {
            let i = self.names.iter().position(|n| n == name).unwrap_or_else(|| {
                self.names.push((*name).to_string());
                self.columns.push(vec![f32::NAN; before]);
                self.names.len() - 1
            });
            self.columns[i].resize(before, f32::NAN);
            self.columns[i].push(*v);
        }
        for c in &mut self.columns {
            c.resize(before + 1, f32::NAN);
        }
    }

    /// Append a later stretch.
    pub fn extend(&mut self, later: &Series) {
        let before = self.t.len();
        let from = self.t.last().map_or(0, |last| later.t.partition_point(|t| t <= last));
        self.t.extend_from_slice(&later.t[from..]);
        for (name, values) in later.names.iter().zip(&later.columns) {
            let i = self.names.iter().position(|n| n == name).unwrap_or_else(|| {
                self.names.push(name.clone());
                self.columns.push(vec![f32::NAN; before]);
                self.names.len() - 1
            });
            self.columns[i].extend_from_slice(&values[from..]);
        }
        let len = self.t.len();
        for c in &mut self.columns {
            c.resize(len, f32::NAN);
        }
    }

    /// Drop everything before `from`.
    pub fn trim_before(&mut self, from: f64) {
        let n = self.t.partition_point(|t| *t < from);
        if n > 0 {
            self.t.drain(..n);
            for c in &mut self.columns {
                c.drain(..n);
            }
        }
    }
}

/// Read the columns that `want` accepts between two moments. Files or chunks
/// that cannot be read are skipped: a hole in the record is not an error.
pub fn read(dir: &Path, from: f64, to: f64, want: impl Fn(&str) -> bool) -> Series {
    let files = threads::each(&files_between(dir, from, to), |path| fs::read(path).unwrap_or_default());
    let mut last = f64::NEG_INFINITY;
    decode(&files, from, to, &mut last, &want)
}

/// The same, one file after the other, for a stretch that is too long to lie
/// in memory as a whole. No moment comes twice.
pub fn read_by_day(dir: &Path, from: f64, to: f64, want: impl Fn(&str) -> bool, mut take: impl FnMut(Series)) {
    let mut last = f64::NEG_INFINITY;
    for path in files_between(dir, from, to) {
        let Ok(bytes) = fs::read(&path) else { continue };
        take(decode(&[bytes], from, to, &mut last, &want));
    }
}

fn files_between(dir: &Path, from: f64, to: f64) -> Vec<PathBuf> {
    // A chunk belongs to the day it starts in and can reach into the next.
    let days = day_of(from - 3600.0)..=day_of(to);
    day_files(dir).into_iter().filter(|(day, _)| days.contains(day)).map(|(_, path)| path).collect()
}

/// The wanted columns of whole files. `last` is the newest moment that was read
/// before, and then the newest one of these.
fn decode(files: &[Vec<u8>], from: f64, to: f64, last: &mut f64, want: &impl Fn(&str) -> bool) -> Series {
    /// Fewer values than this are unpacked before other threads have started.
    const MANY: usize = 1 << 20;
    struct Part<'a> {
        columns: Vec<RawColumn<'a>>,
        ticks: usize,
        /// Those of its ticks that count.
        keep: Range<usize>,
    }
    let mut out = Series::default();
    let mut parts: Vec<Part> = Vec::new();
    for (head, times) in threads::each(files, |bytes| heads_until(bytes, to)).into_iter().flatten() {
        // A clock that was set back can repeat a stretch; the first wins.
        let new = times.partition_point(|t| *t <= *last);
        let Some(end) = times.last().filter(|end| **end >= from && new < times.len()) else { continue };
        *last = *end;
        let keep = new.max(times.partition_point(|t| *t < from))..times.partition_point(|t| *t <= to);
        if keep.is_empty() {
            continue;
        }
        // Nearly every chunk has the columns of the one before it.
        let before = parts.last().map_or(&[][..], |p| &p.columns);
        for (i, c) in head.columns.iter().enumerate() {
            if before.get(i).is_none_or(|b| b.name != c.name) && !out.names.iter().any(|n| n == c.name) && want(c.name) {
                out.names.push(c.name.to_string());
            }
        }
        out.t.extend_from_slice(&times[keep.clone()]);
        parts.push(Part { columns: head.columns, ticks: times.len(), keep });
    }
    let len = out.t.len();
    // None when not one chunk has it in good order.
    let column = |name: &String| -> Option<Vec<f32>> {
        let mut values: Vec<f32> = Vec::with_capacity(len + CHUNK_TICKS);
        let (mut any, mut place) = (false, 0);
        for part in &parts {
            let begin = values.len();
            if part.columns.get(place).is_none_or(|c| c.name != name) {
                place = part.columns.iter().position(|c| c.name == name).unwrap_or(0);
            }
            let raw = part.columns.get(place).filter(|c| c.name == name);
            if raw.and_then(|c| c.unpack_into(part.ticks, &mut values)).is_some() {
                any = true;
            } else {
                // A gap of the same length.
                values.truncate(begin);
                values.resize(begin + part.ticks, f32::NAN);
            }
            values.truncate(begin + part.keep.end);
            values.drain(begin..begin + part.keep.start);
        }
        any.then_some(values)
    };
    let columns = if len * out.names.len() < MANY {
        out.names.iter().map(column).collect()
    } else {
        threads::each(&out.names, column)
    };
    let (names, columns) = out.names.into_iter().zip(columns).filter_map(|(n, c)| Some((n, c?))).unzip();
    Series { t: out.t, names, columns }
}

/// The moment of the oldest record, if there is any.
pub fn oldest(dir: &Path) -> Option<f64> {
    day_files(dir).into_iter().find_map(|(_, path)| {
        let bytes = fs::read(path).ok()?;
        Chunks { bytes: &bytes }.find_map(|c| Head::parse(c).map(|h| h.start))
    })
}

/// Whether anything is recorded at all.
pub fn is_empty(dir: &Path) -> bool {
    day_files(dir).is_empty()
}

// ---- files ----

fn day_of(unix: f64) -> i64 {
    (unix / 86_400.0).floor() as i64
}

fn day_path(dir: &Path, day: i64) -> PathBuf {
    let c = clock::civil(day * 86_400);
    dir.join(format!("{:04}-{:02}-{:02}.{EXTENSION}", c.year, c.month, c.day))
}

/// The day files, oldest first.
fn day_files(dir: &Path) -> Vec<(i64, PathBuf)> {
    let mut out: Vec<(i64, PathBuf)> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            if path.extension()? != EXTENSION {
                return None;
            }
            let stem = path.file_stem()?.to_str()?;
            let mut parts = stem.split('-');
            let (y, m, d) = (parts.next()?.parse().ok()?, parts.next()?.parse().ok()?, parts.next()?.parse().ok()?);
            Some((clock::unix(y, m, d, 0, 0, 0).div_euclid(86_400), path))
        })
        .collect();
    out.sort();
    out
}

/// Keep the newest files. Counted and not compared with today: a clock that is
/// a month ahead for a minute would otherwise delete everything.
fn prune(dir: &Path) {
    let files = day_files(dir);
    let extra = files.len().saturating_sub(KEEP_DAYS + 1);
    for (_, path) in files.into_iter().take(extra) {
        let _ = fs::remove_file(path);
    }
}

/// Add a chunk to a day file. `repair` first cuts off a chunk that a power
/// cut left incomplete: it would hide everything behind it.
fn append(path: &Path, bytes: &[u8], repair: bool) -> std::io::Result<()> {
    let mut f = fs::OpenOptions::new().create(true).truncate(false).read(true).write(true).open(path)?;
    let mut end = f.metadata()?.len();
    if repair && end > 0 {
        let mut all = Vec::new();
        f.read_to_end(&mut all)?;
        let sound = sound_length(&all) as u64;
        if sound < end {
            f.set_len(sound)?;
            end = sound;
        }
    }
    f.seek(SeekFrom::Start(end))?;
    f.write_all(bytes)
}

// ---- chunk format ----
//
// magic, u32 body length, u32 crc of the body; body: f64 start, u16 ticks,
// u16 columns, packed times (u32 length + bytes), then per column: u8 name
// length, name, i32 scale, u32 data length, data.

fn encode(start: f64, times: &[i32], columns: &[Column]) -> Vec<u8> {
    let mut body = Vec::with_capacity(columns.len() * times.len() / 2 + 256);
    body.extend_from_slice(&start.to_le_bytes());
    body.extend_from_slice(&(times.len() as u16).to_le_bytes());
    body.extend_from_slice(&(columns.len() as u16).to_le_bytes());
    let packed = pack(times);
    body.extend_from_slice(&(packed.len() as u32).to_le_bytes());
    body.extend_from_slice(&packed);
    for c in columns {
        let name = &c.name.as_bytes()[..c.name.len().min(255)];
        body.push(name.len() as u8);
        body.extend_from_slice(name);
        body.extend_from_slice(&c.scale.to_le_bytes());
        let packed = pack(&c.values);
        body.extend_from_slice(&(packed.len() as u32).to_le_bytes());
        body.extend_from_slice(&packed);
    }
    let mut out = Vec::with_capacity(body.len() + 12);
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&crc32(&body).to_le_bytes());
    out.extend_from_slice(&body);
    out
}

/// Bodies of the sound chunks of a file, in order.
struct Chunks<'a> {
    bytes: &'a [u8],
}

impl<'a> Iterator for Chunks<'a> {
    type Item = &'a [u8];

    fn next(&mut self) -> Option<&'a [u8]> {
        let (head, rest) = self.bytes.split_at_checked(12)?;
        if head[..4] != MAGIC {
            return None;
        }
        let word = |i: usize| u32::from_le_bytes([head[i], head[i + 1], head[i + 2], head[i + 3]]);
        let (body, rest) = rest.split_at_checked(word(4) as usize)?;
        if crc32(body) != word(8) {
            return None;
        }
        self.bytes = rest;
        Some(body)
    }
}

/// How much of a file is made of sound chunks.
fn sound_length(bytes: &[u8]) -> usize {
    let mut chunks = Chunks { bytes };
    while chunks.next().is_some() {}
    bytes.len() - chunks.bytes.len()
}

/// The sound chunks of a file that start until `to`, and the times of their
/// ticks.
fn heads_until(bytes: &[u8], to: f64) -> Vec<(Head<'_>, Vec<f64>)> {
    let heads = Chunks { bytes }.filter_map(Head::parse).take_while(|head| head.start <= to);
    heads.filter_map(|head| head.times().map(|times| (head, times))).collect()
}

struct RawColumn<'a> {
    name: &'a str,
    scale: i32,
    data: &'a [u8],
}

struct Head<'a> {
    start: f64,
    ticks: usize,
    times: &'a [u8],
    columns: Vec<RawColumn<'a>>,
}

impl<'a> Head<'a> {
    fn parse(body: &'a [u8]) -> Option<Self> {
        let mut at = body;
        let mut take = |n: usize| -> Option<&'a [u8]> {
            let (a, b) = at.split_at_checked(n)?;
            at = b;
            Some(a)
        };
        let start = f64::from_le_bytes(take(8)?.try_into().ok()?);
        let ticks = usize::from(u16::from_le_bytes(take(2)?.try_into().ok()?));
        let n = usize::from(u16::from_le_bytes(take(2)?.try_into().ok()?));
        let len = u32::from_le_bytes(take(4)?.try_into().ok()?) as usize;
        let times = take(len)?;
        let mut columns = Vec::with_capacity(n);
        for _ in 0..n {
            let len = usize::from(take(1)?[0]);
            let name = std::str::from_utf8(take(len)?).ok()?;
            let scale = i32::from_le_bytes(take(4)?.try_into().ok()?);
            let len = u32::from_le_bytes(take(4)?.try_into().ok()?) as usize;
            columns.push(RawColumn { name, scale: scale.max(1), data: take(len)? });
        }
        Some(Self { start, ticks, times, columns })
    }

    fn times(&self) -> Option<Vec<f64>> {
        let mut out = Vec::with_capacity(self.ticks);
        unpack(self.times, self.ticks, |t, run| {
            out.extend(std::iter::repeat_n(self.start + f64::from(t) / 10.0, run));
        })?;
        Some(out)
    }
}

impl RawColumn<'_> {
    /// None when it is damaged; `out` can have a part of it then.
    fn unpack_into(&self, ticks: usize, out: &mut Vec<f32>) -> Option<()> {
        let scale = self.scale as f32;
        unpack(self.data, ticks, |v, run| {
            let v = if v == NONE { f32::NAN } else { v as f32 / scale };
            if run == 1 {
                out.push(v);
            } else {
                out.resize(out.len() + run, v);
            }
        })
    }
}

// ---- number packing ----
//
// Each token is a varint whose two low bits say what it is.

const TOKEN_DELTA: u64 = 0;
const TOKEN_SAME: u64 = 1;
const TOKEN_NONE: u64 = 2;

fn quantize(v: Option<f64>, scale: i32) -> i32 {
    match v {
        Some(v) if v.is_finite() => (v * f64::from(scale)).round().clamp(f64::from(NONE + 1), f64::from(i32::MAX)) as i32,
        _ => NONE,
    }
}

fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push(v as u8 | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn pack(values: &[i32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(values.len());
    let mut last = 0i64;
    let mut i = 0;
    while i < values.len() {
        let v = values[i];
        let same = |x: &i32| if v == NONE { *x == NONE } else { i64::from(*x) == last };
        let run = values[i..].iter().take_while(|x| same(x)).count();
        if run > 0 {
            put_varint(&mut out, (run as u64) << 2 | if v == NONE { TOKEN_NONE } else { TOKEN_SAME });
            i += run;
            continue;
        }
        let delta = i64::from(v) - last;
        let zigzag = ((delta << 1) ^ (delta >> 63)) as u64;
        put_varint(&mut out, zigzag << 2 | TOKEN_DELTA);
        last = i64::from(v);
        i += 1;
    }
    out
}

/// Give `put` each value and how often it follows on itself, `count` values in
/// all. None when the data is damaged.
fn unpack(bytes: &[u8], count: usize, mut put: impl FnMut(i32, usize)) -> Option<()> {
    let mut last = 0i64;
    let mut at = bytes.iter();
    let mut left = count;
    while left > 0 {
        let b = *at.next()?;
        let mut token = u64::from(b & 0x7f);
        if b & 0x80 != 0 {
            let mut shift = 7u32;
            loop {
                let b = *at.next()?;
                token |= u64::from(b & 0x7f).checked_shl(shift)?;
                if b & 0x80 == 0 {
                    break;
                }
                shift += 7;
            }
        }
        let arg = token >> 2;
        match token & 3 {
            TOKEN_DELTA => {
                last += (arg >> 1) as i64 ^ -((arg & 1) as i64);
                put(i32::try_from(last).ok()?, 1);
                left -= 1;
            }
            kind => {
                let run = usize::try_from(arg).ok().filter(|n| *n <= left)?;
                put(if kind == TOKEN_NONE { NONE } else { i32::try_from(last).ok()? }, run);
                left -= run;
            }
        }
    }
    Some(())
}

/// Eight bytes at a time: every chunk is checked at every reading, and byte by
/// byte that took a third of it.
fn crc32(bytes: &[u8]) -> u32 {
    /// The first table is the usual one; each further one is one more byte of
    /// zeros behind it.
    const TABLES: [[u32; 256]; 8] = {
        let mut t = [[0u32; 256]; 8];
        let mut i = 0;
        while i < 256 {
            let mut c = i as u32;
            let mut k = 0;
            while k < 8 {
                c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
                k += 1;
            }
            t[0][i] = c;
            i += 1;
        }
        let mut n = 1;
        while n < 8 {
            let mut i = 0;
            while i < 256 {
                t[n][i] = t[0][(t[n - 1][i] & 0xff) as usize] ^ (t[n - 1][i] >> 8);
                i += 1;
            }
            n += 1;
        }
        t
    };
    let (eights, rest) = bytes.as_chunks::<8>();
    let c = eights.iter().fold(!0u32, |c, b| {
        let low = c ^ u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        let all = [low as u8, (low >> 8) as u8, (low >> 16) as u8, (low >> 24) as u8, b[4], b[5], b[6], b[7]];
        all.iter().zip(TABLES.iter().rev()).fold(0, |c, (b, table)| c ^ table[usize::from(*b)])
    });
    !rest.iter().fold(c, |c, b| TABLES[0][((c ^ u32::from(*b)) & 0xff) as usize] ^ (c >> 8))
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: f64 = 1_797_900_000.0; // 2026-12-22 00:40 UTC

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("fan-curves-store-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn fill(r: &mut Recorder, from: f64, ticks: usize) {
        for i in 0..ticks {
            let temp = 40.0 + (i % 50) as f64 * 0.5;
            let gap = i % 97 == 3;
            r.push(
                from + i as f64,
                &[
                    ("t|cpu", col::TENTHS, (!gap).then_some(temp)),
                    ("r|fan", col::WHOLE, Some(337.0)),
                    ("ch|0|out", col::TENTHS, Some(if i < 100 { 0.0 } else { 20.0 })),
                ],
            );
        }
    }

    #[test]
    fn crc_matches_the_known_check_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b"The quick brown fox jumps over the lazy dog"), 0x414F_A339);
        assert_eq!(crc32(b""), 0);
    }

    fn unpacked(bytes: &[u8], count: usize) -> Option<Vec<i32>> {
        let mut out = Vec::new();
        unpack(bytes, count, |v, run| out.resize(out.len() + run, v))?;
        Some(out)
    }

    #[test]
    fn packing_round_trips_every_kind_of_run() {
        let v = vec![NONE, NONE, 0, 0, 0, 5, -5, NONE, -5, -5, i32::MAX, i32::MIN + 1, 7, 7];
        assert_eq!(unpacked(&pack(&v), v.len()).unwrap(), v);
        assert_eq!(unpacked(&pack(&[]), 0).unwrap(), Vec::<i32>::new());
        // Six hundred equal values cost a few bytes.
        assert!(pack(&[412; 600]).len() <= 4);
        // Damaged data is refused, not a panic or an endless loop.
        assert_eq!(unpacked(&[0x80, 0x80], 5), None);
        assert_eq!(unpacked(&[0xff, 0xff, 0xff, 0xff, 0x0f], 5), None);
    }

    #[test]
    fn what_was_recorded_reads_back() {
        let dir = scratch("roundtrip");
        let mut r = Recorder::open(dir.clone());
        fill(&mut r, T0, 1500);
        // Two full chunks are on disk; the rest waits in memory.
        assert_eq!(read(&dir, 0.0, f64::MAX / 2.0, |_| true).len(), 1200);
        assert_eq!(r.waiting().len(), 300);
        let mut all = read(&dir, T0, T0 + 1e6, |_| true);
        all.extend(&r.waiting());
        assert_eq!(all.len(), 1500);
        assert!((all.t[1499] - (T0 + 1499.0)).abs() < 0.06);
        let temps = all.column("t|cpu").unwrap();
        assert_eq!(temps[0], 40.0);
        assert_eq!(temps[1], 40.5);
        assert!(temps[3].is_nan(), "a missing reading stays missing");
        assert_eq!(all.column("ch|0|out").unwrap()[1499], 20.0);

        // A slice of time, one column only.
        let part = read(&dir, T0 + 700.0, T0 + 710.0, |n| n == "r|fan");
        assert_eq!(part.len(), 11);
        assert_eq!(part.names(), ["r|fan"]);
        drop(r); // writes the rest
        assert_eq!(read(&dir, T0, T0 + 1e6, |_| true).len(), 1500);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn chunks_that_waited_are_the_same_files() {
        let write = |name: &str, held: bool| {
            let dir = scratch(name);
            let mut r = Recorder::open(dir.clone());
            if held {
                r.hold();
            }
            fill(&mut r, T0 + 82_000.0, 5000); // over midnight, UTC
            assert_eq!(is_empty(&dir), held);
            r.release();
            assert_eq!(r.waiting().len(), 200, "what is no whole chunk yet stays in memory");
            fill(&mut r, T0 + 87_000.0, 700);
            drop(r);
            let files: Vec<(i64, Vec<u8>)> =
                day_files(&dir).into_iter().map(|(day, path)| (day, fs::read(path).unwrap())).collect();
            let _ = fs::remove_dir_all(&dir);
            files
        };
        let at_once = write("at-once", false);
        assert_eq!(at_once.len(), 2);
        assert!(at_once == write("held", true));
    }

    #[test]
    fn a_torn_chunk_costs_only_itself() {
        let dir = scratch("torn");
        let mut r = Recorder::open(dir.clone());
        fill(&mut r, T0, 1200);
        r.flush();
        let path = day_files(&dir)[0].1.clone();
        let whole = fs::read(&path).unwrap();
        fs::write(&path, &whole[..whole.len() - 7]).unwrap(); // the power went out
        assert_eq!(read(&dir, T0, T0 + 1e6, |_| true).len(), 600);
        // The next session's chunk lands behind the sound ones.
        let mut r = Recorder::open(dir.clone());
        fill(&mut r, T0 + 2000.0, 50);
        r.flush();
        let all = read(&dir, T0, T0 + 1e6, |_| true);
        assert_eq!(all.len(), 650);
        assert!((all.t[600] - (T0 + 2000.0)).abs() < 0.06);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn new_columns_and_a_jump_of_the_clock_start_new_chunks() {
        let dir = scratch("columns");
        let mut r = Recorder::open(dir.clone());
        fill(&mut r, T0, 10);
        r.push(T0 + 10.0, &[("t|gpu", col::TENTHS, Some(36.0))]);
        r.push(T0 + 11.0, &[("t|gpu", col::TENTHS, Some(37.0))]);
        r.push(T0 + 9000.0, &[("t|gpu", col::TENTHS, Some(38.0))]); // slept
        r.push(T0 + 5000.0, &[("t|gpu", col::TENTHS, Some(39.0))]); // clock set back
        r.flush();
        let all = read(&dir, T0, T0 + 1e6, |_| true);
        assert_eq!(all.len(), 13, "the stretch that the clock repeated is left out");
        assert!(all.column("t|gpu").unwrap()[0].is_nan());
        assert_eq!(all.column("t|gpu").unwrap()[12], 38.0);
        assert!(all.column("t|cpu").unwrap()[12].is_nan());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_clock_that_goes_back_a_little_costs_only_that() {
        let dir = scratch("back");
        let mut r = Recorder::open(dir.clone());
        fill(&mut r, T0, 100);
        fill(&mut r, T0 + 97.0, 100); // set back by three seconds
        r.flush();
        let all = read(&dir, T0, T0 + 1e6, |_| true);
        assert_eq!(all.len(), 197);
        assert!(all.t.windows(2).all(|w| w[1] > w[0]));
        assert_eq!(all.column("r|fan").unwrap().len(), 197);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_month_stays_and_clear_forgets_everything() {
        let dir = scratch("prune");
        let mut r = Recorder::open(dir.clone());
        let day = |d: usize| T0 + d as f64 * 86_400.0;
        for d in 0..35 {
            fill(&mut r, day(d), 2);
            r.flush();
        }
        assert_eq!(day_files(&dir).len(), KEEP_DAYS + 1);
        assert!((oldest(&dir).unwrap() - day(4)).abs() < 1.0);
        // The clock is wrong by half a year for a moment.
        fill(&mut r, day(200), 2);
        r.flush();
        assert_eq!(day_files(&dir).len(), KEEP_DAYS + 1, "it costs one day and not all of them");
        r.clear();
        assert!(is_empty(&dir));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_chunk_that_cannot_be_written_is_lost_and_the_next_one_is_not() {
        let dir = scratch("trouble");
        let mut r = Recorder::open(dir.clone());
        fs::remove_dir_all(&dir).unwrap();
        fill(&mut r, T0, 10);
        r.flush();
        assert!(r.trouble().is_some());
        fs::create_dir_all(&dir).unwrap();
        fill(&mut r, T0 + 600.0, 10);
        r.flush();
        assert!(r.trouble().is_none());
        assert_eq!(read(&dir, T0, T0 + 1e6, |_| true).len(), 10);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn without_files_the_last_minutes_stay_in_memory() {
        let dir = scratch("memory");
        let mut r = Recorder::open(dir.clone());
        r.on_disk = false;
        fill(&mut r, T0, 5000);
        assert!(is_empty(&dir));
        let w = r.waiting();
        assert!((CHUNK_TICKS..=2 * CHUNK_TICKS).contains(&w.len()), "{}", w.len());
        assert!((w.t.last().unwrap() - (T0 + 4999.0)).abs() < 0.06);
        assert!((w.t[0] - (T0 + 5000.0 - w.len() as f64)).abs() < 0.06);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn series_join_without_repeating_a_moment() {
        let mut a = Series::default();
        a.push(1.0, &[("x", 1.0)]);
        a.push(2.0, &[("x", 2.0), ("y", 5.0)]);
        let mut b = Series::default();
        b.push(2.0, &[("x", 2.0)]);
        b.push(3.0, &[("x", 3.0), ("z", 9.0)]);
        a.extend(&b);
        assert_eq!(a.t, [1.0, 2.0, 3.0]);
        assert_eq!(a.column("x").unwrap(), [1.0, 2.0, 3.0]);
        assert!(a.column("y").unwrap()[2].is_nan() && a.column("z").unwrap()[0].is_nan());
        assert_eq!(a.column("z").unwrap()[2], 9.0);
        a.trim_before(2.0);
        assert_eq!(a.column("y").unwrap()[0], 5.0);
    }
}
