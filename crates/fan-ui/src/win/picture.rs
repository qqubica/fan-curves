//! `fan-ui --picture FILE [option value]…`: the window as a PNG, without a
//! window. For the screenshots of the documentation, and for looking at a
//! change on a PC whose screen is off or in use.
//!
//! Options: `channel N`, `tab response|fans|journal|checkup`, `range SECONDS`,
//! `back SECONDS` (how far the history is scrolled back), `simple 1`,
//! `scale 1.5`, `mouse X,Y`, `click X,Y`, `double X,Y`, `type TEXT` (`<` is the
//! Backspace key), `tabs N` (presses the key), `drag X,Y,X2,Y2` (keeps
//! holding), `swipe X,Y,X2,Y2` (lets go), `wait SECONDS` (without it the
//! picture is taken as soon as everything is there).

use std::io;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use super::canvas::{save_png, Canvas};
use super::unix_now;
use crate::app::{App, Tab};
use crate::link::Link;
use crate::paint::{pt, Point};
use crate::ui::{Input, Key, Memory, Ui};
use crate::work::Worker;
use crate::{theme, view};

fn points(text: &str) -> Vec<Point> {
    let numbers: Vec<f32> = text.split(',').filter_map(|v| v.parse().ok()).collect();
    numbers.chunks_exact(2).map(|p| pt(p[0], p[1])).collect()
}

/// Until a daemon answers. A simulated one lives through a day first.
const PATIENCE_SECONDS: f64 = 3.0;
const PATIENCE_WITH_A_SIMULATION_SECONDS: f64 = 30.0;
/// Until the history has been read, once a daemon answers.
const READING_SECONDS: f64 = 5.0;

pub fn take(args: &[String], simulation: bool) -> io::Result<()> {
    let wrong = || io::Error::other("--picture FILE [option value]…");
    let (file, options) = args.split_first().ok_or_else(wrong)?;
    let mut app = App::new(unix_now());
    let mut canvas = Canvas::new().map_err(io::Error::other)?;
    let (tell, news) = channel();
    let also = tell.clone();
    let link = Link::start(move |n| drop(tell.send(n)));
    let worker = Worker::start(move |n| drop(also.send(n)));
    let (mut scale, mut wait, mut channel) = (1.0f32, None, 0);
    let (mut mouse, mut click, mut drag, mut swipe) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let (mut double, mut typed, mut tabs) = (Vec::new(), String::new(), 0);
    for option in options.chunks(2) {
        let [name, value] = option else { return Err(wrong()) };
        let number = value.parse::<f64>().unwrap_or(0.0);
        match name.as_str() {
            "channel" => channel = number as usize,
            "tab" => {
                app.tab = match value.as_str() {
                    "fans" => Tab::Fans,
                    "journal" => Tab::Journal,
                    "checkup" => Tab::Checkup,
                    _ => Tab::Response,
                }
            }
            "range" => app.view.seconds = number,
            "back" => app.view.end = Some(app.now - number),
            "simple" => app.developer = number == 0.0,
            "scale" => scale = number as f32,
            "wait" => wait = Some(number),
            "mouse" => mouse = points(value),
            "click" => click = points(value),
            "drag" => drag = points(value),
            "swipe" => swipe = points(value),
            "double" => double = points(value),
            "type" => typed = value.clone(),
            "tabs" => tabs = number as usize,
            _ => return Err(wrong()),
        }
    }
    let start = Instant::now();
    let mut memory = Memory::default();
    memory.still = true;
    let mut step = |app: &mut App, input: Input| {
        app.now = unix_now();
        while let Ok(n) = news.try_recv() {
            app.hear(n);
        }
        if app.ready() {
            app.select(channel);
        }
        let (w, h) = view::size(app.developer);
        canvas.resize((w * scale).round() as i32, (h * scale).round() as i32, scale);
        canvas.begin(theme::CANVAS);
        let input = Input { now: start.elapsed().as_secs_f64(), ..input };
        let begun = Instant::now();
        let mut ui = Ui::new(&mut canvas, &input, &mut memory);
        view::window(&mut ui, app);
        canvas.end();
        app.plan();
        link.fresh.store(std::mem::take(&mut app.wants_inventory), std::sync::atomic::Ordering::Relaxed);
        app.outbox.drain(..).for_each(|r| link.send(r));
        app.jobs.drain(..).for_each(|j| worker.ask(j));
        begun.elapsed()
    };
    let at = |p: Option<&Point>| Input { mouse: p.copied(), ..Default::default() };
    let mut rest_until = |app: &mut App, input: &Input, seconds: f64, enough: fn(&App) -> bool| {
        let until = Instant::now() + Duration::from_secs_f64(seconds);
        let mut slowest = Duration::ZERO;
        while Instant::now() < until && !enough(app) {
            slowest = step(app, input.clone());
            std::thread::sleep(Duration::from_millis(40));
        }
        slowest
    };
    if wait.is_none() {
        let patience = if simulation { PATIENCE_WITH_A_SIMULATION_SECONDS } else { PATIENCE_SECONDS };
        rest_until(&mut app, &at(None), patience, App::ready);
        if app.ready() {
            rest_until(&mut app, &at(None), READING_SECONDS, App::has_everything);
        }
    }
    let mut rest = |app: &mut App, input: &Input, seconds: f64| rest_until(app, input, seconds, |_| false);
    rest(&mut app, &at(None), wait.unwrap_or(0.0));
    for p in &click {
        rest(&mut app, &Input { pressed: true, ..at(Some(p)) }, 0.01);
        rest(&mut app, &Input { released: true, ..at(Some(p)) }, 0.01);
        rest(&mut app, &at(Some(p)), 1.0);
    }
    for p in &double {
        rest(&mut app, &Input { pressed: true, double: true, ..at(Some(p)) }, 0.01);
        rest(&mut app, &Input { released: true, ..at(Some(p)) }, 0.01);
    }
    for _ in 0..tabs {
        rest(&mut app, &Input { keys: vec![Key::Tab], ..at(None) }, 0.01);
    }
    for c in typed.chars() {
        let input =
            if c == '<' { Input { keys: vec![Key::Backspace], ..at(None) } } else { Input { typed: c.into(), ..at(None) } };
        rest(&mut app, &input, 0.01);
    }
    for way in swipe.chunks_exact(2) {
        rest(&mut app, &Input { pressed: true, ..at(Some(&way[0])) }, 0.01);
        rest(&mut app, &at(Some(&way[1])), 0.01);
        rest(&mut app, &Input { released: true, ..at(Some(&way[1])) }, 0.01);
        rest(&mut app, &at(None), 1.0);
    }
    if let [from, .., to] = drag[..] {
        rest(&mut app, &Input { pressed: true, ..at(Some(&from)) }, 0.01);
        rest(&mut app, &at(Some(&to)), 1.5);
        mouse = vec![to];
    }
    let took = rest(&mut app, &at(mouse.first()), if mouse.is_empty() { 0.2 } else { 1.0 });
    save_png(&canvas, std::path::Path::new(file)).map_err(io::Error::other)?;
    println!("one picture takes {took:.1?}");
    Ok(())
}
