//! Finds tablets over USB and sets them up: installs the app if needed, opens
//! a tunnel back to this computer and starts the app.

use crate::log;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use tabdisplay_core::{protocol::TOKEN_LEN, DEFAULT_PORT};

const PACKAGE: &str = "io.github.matthjs.tabdisplay";
/// The tablet app's `versionCode` in this build. scripts/build.sh sets both.
const APP_VERSION: u32 = parse_build(option_env!("TABDISPLAY_BUILD"));

const fn parse_build(s: Option<&str>) -> u32 {
    let Some(s) = s else { return 1 };
    match u32::from_str_radix(s, 10) {
        Ok(n) => n,
        Err(_) => panic!("TABDISPLAY_BUILD must be a number"),
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Tablet {
    None,
    /// Plugged in, but the "Allow USB debugging?" prompt isn't answered.
    Unauthorized,
    Preparing,
    Ready,
    /// Plugged in, but its debugging link hangs. Only replugging helps.
    Stuck,
    Problem(String),
}

/// How often to check that a tablet on the cable really uses it.
const WATCH_EVERY: Duration = Duration::from_secs(3);
/// Tries per connection, so a cable that doesn't work can't interrupt Wi-Fi
/// forever.
const MAX_TRIES: u32 = 4;

#[derive(Default)]
struct Watch {
    /// How many checks in a row a tablet was offline.
    offline: u32,
    /// Checks and tries while streaming over Wi-Fi with the cable in.
    waited: u32,
    tries: u32,
}

pub struct Adb {
    path: PathBuf,
    port: u16,
    token: Mutex<String>,
    auto: AtomicBool,
    ready: Mutex<Vec<String>>,
    offline: AtomicBool,
    /// Set while a tablet streams over Wi-Fi.
    on_wifi: Arc<AtomicBool>,
    notify: Box<dyn Fn(Tablet) + Send + Sync>,
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

fn find_adb() -> Option<PathBuf> {
    let exe = if cfg!(windows) { "adb.exe" } else { "adb" };
    let home = dirs::home_dir().unwrap_or_default();
    let mut dirs: Vec<PathBuf> = std::env::current_exe().ok().and_then(|p| Some(p.parent()?.to_path_buf())).into_iter().collect();
    for v in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
        dirs.extend(std::env::var_os(v).map(|d| Path::new(&d).join("platform-tools")));
    }
    dirs.push(home.join("Library/Android/sdk/platform-tools"));
    dirs.push(home.join("Android/Sdk/platform-tools"));
    dirs.push("/opt/homebrew/bin".into());
    dirs.push("/usr/local/bin".into());
    dirs.extend(std::env::var_os("PATH").iter().flat_map(std::env::split_paths));
    dirs.into_iter().map(|d| d.join(exe)).find(|p| p.is_file())
}

/// The tablet app, when it is bundled next to this program.
fn bundled_apk() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    [dir.join("../Resources/TabDisplay.apk"), dir.join("TabDisplay.apk")].into_iter().find(|p| p.is_file())
}

impl Adb {
    pub fn start(
        port: u16,
        token: [u8; TOKEN_LEN],
        auto: bool,
        on_wifi: Arc<AtomicBool>,
        notify: impl Fn(Tablet) + Send + Sync + 'static,
    ) -> Option<Arc<Self>> {
        let adb = Arc::new(Self {
            path: find_adb()?,
            port,
            token: Mutex::new(hex(&token)),
            auto: AtomicBool::new(auto),
            ready: Mutex::default(),
            offline: AtomicBool::new(false),
            on_wifi,
            notify: Box::new(notify),
        });
        let a = adb.clone();
        thread::Builder::new()
            .name("td-adb".into())
            .spawn(move || loop {
                if let Err(e) = a.track() {
                    log!("adb: {e}");
                }
                a.ready.lock().unwrap().clear();
                a.offline.store(false, Ordering::Relaxed);
                (a.notify)(Tablet::None);
                thread::sleep(Duration::from_secs(2));
            })
            .ok()?;
        let a = adb.clone();
        thread::Builder::new()
            .name("td-usb-watch".into())
            .spawn(move || {
                let mut w = Watch::default();
                loop {
                    thread::sleep(WATCH_EVERY);
                    a.watch(&mut w);
                }
            })
            .ok()?;
        Some(adb)
    }

    /// Gets a tablet that is plugged in onto the cable if that didn't work the
    /// first time.
    fn watch(&self, w: &mut Watch) {
        w.offline = if self.offline.load(Ordering::Relaxed) { w.offline + 1 } else { 0 };
        match w.offline {
            // Tablets are briefly offline while connecting, so wait first.
            2 | 4 => {
                log!("the tablet's USB link is offline; reconnecting it");
                let _ = self.run(&["reconnect", "offline"]);
            }
            6 => {
                log!("the tablet's USB link hangs; the cable has to be replugged");
                (self.notify)(Tablet::Stuck);
            }
            _ => {}
        }
        let ready = self.ready.lock().unwrap().clone();
        if ready.is_empty() || !self.on_wifi.load(Ordering::Relaxed) || !self.auto.load(Ordering::Relaxed) {
            w.waited = 0;
            if ready.is_empty() {
                w.tries = 0;
            }
            return;
        }
        w.waited += 1;
        if w.waited >= 2 && w.tries < MAX_TRIES {
            w.waited = 0;
            w.tries += 1;
            log!("on Wi-Fi although the cable is in; trying USB again");
            for serial in &ready {
                self.prepare(serial, false);
            }
        }
    }

    /// Uses a new pairing secret from the next connection on.
    pub fn set_token(&self, token: [u8; TOKEN_LEN]) {
        *self.token.lock().unwrap() = hex(&token);
    }

    pub fn set_auto(&self, on: bool) {
        self.auto.store(on, Ordering::Relaxed);
    }

    /// Starts the app on every connected tablet, whatever `auto` says.
    pub fn connect_now(self: &Arc<Self>) {
        let a = self.clone();
        thread::spawn(move || {
            for serial in a.ready.lock().unwrap().clone() {
                a.prepare(&serial, true);
            }
        });
    }

    fn run(&self, args: &[&str]) -> io::Result<String> {
        let o = Command::new(&self.path).args(args).output()?;
        let out = String::from_utf8_lossy(&o.stdout).trim().to_string();
        if o.status.success() {
            return Ok(out);
        }
        let err = String::from_utf8_lossy(&o.stderr).trim().to_string();
        Err(io::Error::other(if err.is_empty() { out } else { err }))
    }

    /// Follows adb's device list. It pushes changes, so nothing is polled.
    fn track(self: &Arc<Self>) -> io::Result<()> {
        self.run(&["start-server"])?;
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, 5037));
        let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(2))?;
        let request = "host:track-devices";
        write!(s, "{:04x}{request}", request.len())?;
        let mut status = [0; 4];
        s.read_exact(&mut status)?;
        if &status != b"OKAY" {
            return Err(io::Error::other("adb refused to list devices"));
        }
        loop {
            let mut n = [0; 4];
            s.read_exact(&mut n)?;
            let n = std::str::from_utf8(&n).ok().and_then(|n| usize::from_str_radix(n, 16).ok());
            let mut list = vec![0; n.ok_or(io::ErrorKind::InvalidData)?];
            s.read_exact(&mut list)?;
            self.devices_changed(&parse_devices(&String::from_utf8_lossy(&list)));
        }
    }

    fn devices_changed(self: &Arc<Self>, devices: &[(String, String)]) {
        let online: Vec<&String> = devices.iter().filter(|d| d.1 == "device").map(|d| &d.0).collect();
        let new: Vec<String> = {
            let mut ready = self.ready.lock().unwrap();
            ready.retain(|s| online.contains(&s));
            let new: Vec<String> = online.into_iter().filter(|s| !ready.contains(s)).cloned().collect();
            ready.extend(new.iter().cloned());
            new
        };
        let ready = !self.ready.lock().unwrap().is_empty();
        self.offline.store(!ready && devices.iter().any(|d| d.1 == "offline"), Ordering::Relaxed);
        if !ready {
            let waiting = devices.iter().any(|d| d.1 == "unauthorized");
            (self.notify)(if waiting { Tablet::Unauthorized } else { Tablet::None });
        }
        for serial in new {
            let a = self.clone();
            thread::spawn(move || a.prepare(&serial, false));
        }
    }

    fn prepare(&self, serial: &str, force: bool) {
        match self.try_prepare(serial, force) {
            Ok(Some(t)) => (self.notify)(t),
            Ok(None) => {}
            Err(e) => {
                log!("tablet setup failed: {e}");
                let first = e.to_string().lines().next().unwrap_or("").chars().take(80).collect();
                (self.notify)(Tablet::Problem(first));
            }
        }
    }

    fn try_prepare(&self, serial: &str, force: bool) -> io::Result<Option<Tablet>> {
        // Leave phones alone, so charging one never installs anything on it.
        let kind = self.run(&["-s", serial, "shell", "getprop ro.build.characteristics"])?;
        let installed = self.installed_version(serial)?;
        if !kind.contains("tablet") && installed.is_none() {
            log!("ignoring a device that isn't a tablet");
            return Ok(None);
        }
        if !force && !self.auto.load(Ordering::Relaxed) {
            return Ok(Some(Tablet::Ready));
        }
        (self.notify)(Tablet::Preparing);
        if installed.is_none_or(|v| v < APP_VERSION) {
            let apk = bundled_apk().ok_or_else(|| io::Error::other("the tablet app isn't installed"))?;
            log!("installing the tablet app");
            let apk = apk.to_string_lossy();
            if let Err(e) = self.run(&["-s", serial, "install", "-r", &apk]) {
                // A build signed with another key can't replace the old one.
                if !e.to_string().contains("INSTALL_FAILED_UPDATE_INCOMPATIBLE") {
                    return Err(e);
                }
                self.run(&["-s", serial, "uninstall", PACKAGE])?;
                self.run(&["-s", serial, "install", &apk])?;
            }
        }
        let (there, here) = (format!("tcp:{DEFAULT_PORT}"), format!("tcp:{}", self.port));
        self.run(&["-s", serial, "reverse", &there, &here])?;
        let start = format!("am start -n {PACKAGE}/.MainActivity --es token {}", self.token.lock().unwrap());
        self.run(&["-s", serial, "shell", &start])?;
        Ok(Some(Tablet::Ready))
    }

    fn installed_version(&self, serial: &str) -> io::Result<Option<u32>> {
        let out = self.run(&["-s", serial, "shell", &format!("dumpsys package {PACKAGE} | grep versionCode; true")])?;
        Ok(parse_version(&out))
    }
}

fn parse_devices(list: &str) -> Vec<(String, String)> {
    list.lines().filter_map(|l| l.split_once('\t')).map(|(a, b)| (a.to_string(), b.trim().to_string())).collect()
}

fn parse_version(out: &str) -> Option<u32> {
    let rest = out.split_once("versionCode=")?.1;
    rest.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_adb_output() {
        let d = parse_devices("ABC\tdevice\nXYZ\tunauthorized\n");
        assert_eq!(d, [("ABC".into(), "device".into()), ("XYZ".into(), "unauthorized".into())]);
        assert!(parse_devices("").is_empty());
        assert_eq!(parse_version("    versionCode=12 minSdk=30 targetSdk=35"), Some(12));
        assert_eq!(parse_version(""), None);
    }
}
