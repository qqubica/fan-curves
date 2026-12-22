//! Everything that knows about Windows.

mod canvas;
mod picture;
mod sim;
mod window;

use std::path::PathBuf;

pub fn unix_now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

const USAGE: &str = "\
fan-ui                               the window
fan-ui --sim                         with a simulated PC of its own
fan-ui --picture FILE [option value]…   the window as a PNG";

pub fn start(args: Vec<String>) {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let result = match words[..] {
        [] => window::run(place()).map_err(|e| e.to_string()),
        ["--sim"] => sim::with_simulation(|| window::run(None).map_err(|e| e.to_string())),
        ["--picture", ..] => picture::take(&args[1..], false).map_err(|e| e.to_string()),
        ["--sim", "--picture", ..] => sim::with_simulation(|| picture::take(&args[2..], true).map_err(|e| e.to_string())),
        _ => Err(USAGE.into()),
    };
    if let Err(e) = result {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

/// The file that remembers where the window was.
fn place() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("FanCurves").join("window.json"))
}
