//! A small log file, because menu bar apps have no visible output.

use std::fs::File;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

static LOG: OnceLock<(Instant, Mutex<Option<File>>)> = OnceLock::new();

pub fn path() -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        Some(dirs::home_dir()?.join("Library/Logs/TabDisplay.log"))
    } else {
        Some(dirs::state_dir().or_else(dirs::cache_dir)?.join("tabdisplay.log"))
    }
}

pub fn write(line: std::fmt::Arguments) {
    let (start, file) = LOG.get_or_init(|| (Instant::now(), Mutex::new(path().and_then(|p| File::create(p).ok()))));
    let line = format!("{:9.3} {line}\n", start.elapsed().as_secs_f32());
    eprint!("{line}");
    if let Some(f) = file.lock().unwrap().as_mut() {
        let _ = f.write_all(line.as_bytes());
    }
}

#[macro_export]
macro_rules! log {
    ($($a:tt)*) => { $crate::log::write(format_args!($($a)*)) };
}
