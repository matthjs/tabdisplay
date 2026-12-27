use serde::{Deserialize, Serialize};
use std::fs;
use std::io;
use std::path::PathBuf;
use tabdisplay_core::protocol::{ClientSettings, Orientation, TOKEN_LEN};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    Extend,
    Mirror,
}

/// How large things appear on the tablet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Scale {
    Larger,
    Balanced,
    MoreSpace,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Quality {
    Saver,
    High,
    Maximum,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Rotation {
    Auto,
    Landscape,
    Portrait,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub mode: Mode,
    pub scale: Scale,
    pub quality: Quality,
    pub rotation: Rotation,
    pub fps: u32,
    pub overlay: bool,
    pub auto_connect: bool,
    pub wifi: bool,
    pub touch: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            mode: Mode::Extend,
            scale: Scale::Larger,
            quality: Quality::High,
            rotation: Rotation::Auto,
            fps: 120,
            overlay: false,
            auto_connect: true,
            wifi: true,
            touch: false,
        }
    }
}

impl Settings {
    /// Target bitrate, scaled so 60 Hz frames are as sharp as 120 Hz ones.
    pub fn bitrate(&self) -> u32 {
        let at_120 = match self.quality {
            Quality::Saver => 40_000_000,
            Quality::High => 100_000_000,
            Quality::Maximum => 160_000_000,
        };
        if self.fps > 60 { at_120 } else { at_120 * 3 / 5 }
    }

    pub fn client(&self) -> ClientSettings {
        ClientSettings {
            overlay: self.overlay,
            touch: self.touch,
            orientation: match self.rotation {
                Rotation::Auto => Orientation::Auto,
                Rotation::Landscape => Orientation::Landscape,
                Rotation::Portrait => Orientation::Portrait,
            },
        }
    }

    /// True if going from `old` to `self` needs a new video stream.
    pub fn restarts_stream(&self, old: &Self) -> bool {
        (self.mode, self.scale, self.quality, self.fps) != (old.mode, old.scale, old.quality, old.fps)
    }
}

/// (framebuffer pixels, desktop points) for a tablet of `w` x `h` pixels.
pub fn desktop_size(scale: Scale, w: u32, h: u32) -> ((u32, u32), (u32, u32)) {
    let even = |v: u32| v / 2 * 2;
    match scale {
        Scale::Larger => ((even(w), even(h)), (even(w) / 2, even(h) / 2)),
        Scale::Balanced => {
            // Drawn at 125% and scaled down, like macOS's own "More Space".
            let (pw, ph) = (even(w * 5 / 8), even(h * 5 / 8));
            ((pw * 2, ph * 2), (pw, ph))
        }
        Scale::MoreSpace => ((even(w), even(h)), (even(w), even(h))),
    }
}

/// Largest even size with the source's shape that fits the tablet.
pub fn fit(src: (u32, u32), dst: (u32, u32)) -> (u32, u32) {
    let (sw, sh, dw, dh) = (src.0.max(1) as u64, src.1.max(1) as u64, dst.0 as u64, dst.1 as u64);
    let (w, h) = if dw * sh <= dh * sw { (dw, dw * sh / sw) } else { (dh * sw / sh, dh) };
    ((w as u32 / 2 * 2).max(2), (h as u32 / 2 * 2).max(2))
}

fn dir() -> io::Result<PathBuf> {
    let d = dirs::config_dir().ok_or(io::ErrorKind::NotFound)?.join("TabDisplay");
    fs::create_dir_all(&d)?;
    Ok(d)
}

pub fn load() -> Settings {
    dir()
        .and_then(|d| fs::read(d.join("settings.json")))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

pub fn save(s: &Settings) -> io::Result<()> {
    fs::write(dir()?.join("settings.json"), serde_json::to_vec_pretty(s)?)
}

/// The secret that proves a connection comes from a tablet this computer set
/// up. Without it, any app on the tablet could watch the screen.
pub fn token() -> io::Result<[u8; TOKEN_LEN]> {
    match fs::read(dir()?.join("token")).ok().and_then(|b| b.try_into().ok()) {
        Some(t) => Ok(t),
        None => new_token(),
    }
}

/// Replaces the secret, which unpairs every tablet.
pub fn new_token() -> io::Result<[u8; TOKEN_LEN]> {
    let path = dir()?.join("token");
    let mut t = [0u8; TOKEN_LEN];
    getrandom::fill(&mut t).map_err(|e| io::Error::other(e.to_string()))?;
    let _ = fs::remove_file(&path);
    let mut o = fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    io::Write::write_all(&mut o.open(&path)?, &t)?;
    Ok(t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_sizes_for_tab_s9() {
        assert_eq!(desktop_size(Scale::Larger, 2560, 1600), ((2560, 1600), (1280, 800)));
        assert_eq!(desktop_size(Scale::Balanced, 2560, 1600), ((3200, 2000), (1600, 1000)));
        assert_eq!(desktop_size(Scale::Balanced, 1600, 2560), ((2000, 3200), (1000, 1600)));
        assert_eq!(desktop_size(Scale::MoreSpace, 1600, 2560), ((1600, 2560), (1600, 2560)));
    }

    #[test]
    fn mirroring_keeps_shape() {
        assert_eq!(fit((3024, 1964), (2560, 1600)), (2462, 1600));
        assert_eq!(fit((3024, 1964), (1600, 2560)), (1600, 1038));
        assert_eq!(fit((0, 0), (1600, 2560)), (1600, 1600));
    }

    #[test]
    fn older_settings_files_still_load() {
        let s: Settings = serde_json::from_str(r#"{"fps":60}"#).unwrap();
        assert_eq!(s, Settings { fps: 60, ..Default::default() });
    }
}
