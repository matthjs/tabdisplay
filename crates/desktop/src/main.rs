//! TabDisplay's menu bar app.

#![cfg_attr(windows, windows_subsystem = "windows")]

mod adb;
mod config;
mod controller;
mod input;
mod log;
mod platform;

use adb::{Adb, Tablet};
use config::{Mode, Quality, Rotation, Scale, Settings};
use controller::{Msg, Status};
use std::error::Error;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tabdisplay_core::host::{Host, HostConfig, Listener};
use tabdisplay_core::secure::{public_id, Token};
use tabdisplay_core::{Link, DEFAULT_PORT, WIFI_PORT};
use tao::event::{Event, StartCause};
use tao::event_loop::{ControlFlow, EventLoopBuilder};
use tray_icon::menu::{CheckMenuItem, IsMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

/// Frames allowed between capture and decode. Fewer lowers the worst delay;
/// too few leaves the encoder and decoder waiting for each other.
const MAX_IN_FLIGHT: usize = 4;
/// Wi-Fi has small hiccups that would otherwise cause skipped frames.
const MAX_IN_FLIGHT_WIFI: usize = 5;
const MAX_ENCODING: usize = 2;

/// Lets the limits be compared without rebuilding.
fn limit(name: &str, default: usize) -> usize {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default)
}

enum AppEvent {
    Menu(MenuId),
    Status(Status),
    InputPermission(bool),
}

/// Everything that makes this computer reachable over Wi-Fi.
struct Wifi {
    listener: Listener,
    advert: Option<platform::Advert>,
}

impl Wifi {
    fn start(host: &Host, token: &Token) -> Option<Self> {
        let listener = host.listen(Link::Wifi, WIFI_PORT).inspect_err(|e| log!("Wi-Fi is unavailable: {e}")).ok()?;
        let mut w = Self { listener, advert: None };
        w.announce(token);
        Some(w)
    }

    fn announce(&mut self, token: &Token) {
        self.advert = platform::Advert::new(self.listener.port(), &public_id(token));
        if self.advert.is_none() {
            log!("couldn't announce this computer on the network");
        }
    }
}

/// A group of menu items of which exactly one is ticked.
struct Choice<T> {
    menu: Submenu,
    items: Vec<(CheckMenuItem, T)>,
}

impl<T: Copy + PartialEq> Choice<T> {
    fn new(title: &str, current: T, options: &[(&str, T)]) -> Result<Self, Box<dyn Error>> {
        let menu = Submenu::new(title, true);
        let mut items = Vec::new();
        for &(label, value) in options {
            let item = CheckMenuItem::new(label, true, value == current, None);
            menu.append(&item)?;
            items.push((item, value));
        }
        Ok(Self { menu, items })
    }

    /// Applies a click to `target` if it was on one of these items.
    fn clicked(&self, id: &MenuId, target: &mut T) -> bool {
        let Some((_, value)) = self.items.iter().find(|(i, _)| i.id() == id) else { return false };
        *target = *value;
        for (i, v) in &self.items {
            i.set_checked(v == value);
        }
        true
    }
}

struct Ui {
    status: MenuItem,
    permission: MenuItem,
    input_permission: MenuItem,
    touch: CheckMenuItem,
    mode: Choice<Mode>,
    scale: Choice<Scale>,
    fps: Choice<u32>,
    quality: Choice<Quality>,
    rotation: Choice<Rotation>,
    overlay: CheckMenuItem,
    auto: CheckMenuItem,
    wifi: CheckMenuItem,
    forget: MenuItem,
    connect: MenuItem,
    quit: MenuItem,
    tray: Option<TrayIcon>,
}

impl Ui {
    fn new(s: &Settings) -> Result<Self, Box<dyn Error>> {
        Ok(Self {
            status: MenuItem::new("Starting…", false, None),
            permission: MenuItem::new("Open Screen Recording Settings…", false, None),
            input_permission: MenuItem::new("Allow touch in Accessibility Settings…", false, None),
            touch: CheckMenuItem::new("Touch and S Pen", true, s.touch, None),
            mode: Choice::new("Display", s.mode, &[("Extend the desktop", Mode::Extend), ("Mirror this Mac", Mode::Mirror)])?,
            scale: Choice::new(
                "Text size",
                s.scale,
                &[("Larger text", Scale::Larger), ("Balanced", Scale::Balanced), ("More space", Scale::MoreSpace)],
            )?,
            fps: Choice::new("Refresh rate", s.fps, &[("120 Hz", 120), ("60 Hz (saves battery)", 60)])?,
            quality: Choice::new(
                "Quality",
                s.quality,
                &[("Battery saver", Quality::Saver), ("High", Quality::High), ("Maximum", Quality::Maximum)],
            )?,
            rotation: Choice::new(
                "Rotation",
                s.rotation,
                &[
                    ("Follow the tablet", Rotation::Auto),
                    ("Lock to landscape", Rotation::Landscape),
                    ("Lock to portrait", Rotation::Portrait),
                ],
            )?,
            overlay: CheckMenuItem::new("Show performance on tablet", true, s.overlay, None),
            auto: CheckMenuItem::new("Connect when plugged in", true, s.auto_connect, None),
            wifi: CheckMenuItem::new("Allow Wi-Fi", true, s.wifi, None),
            forget: MenuItem::new("Forget paired tablets", true, None),
            connect: MenuItem::new("Connect USB tablet now", true, None),
            quit: MenuItem::new("Quit TabDisplay", true, None),
            tray: None,
        })
    }

    fn show(&mut self) -> Result<(), Box<dyn Error>> {
        let sep = PredefinedMenuItem::separator;
        let (a, b, c) = (sep(), sep(), sep());
        let items: [&dyn IsMenuItem; 18] = [
            &self.status, &self.permission, &self.input_permission, &a, &self.mode.menu, &self.scale.menu, &self.rotation.menu, &self.fps.menu,
            &self.quality.menu, &b, &self.touch, &self.overlay, &self.wifi, &self.auto, &self.connect, &self.forget, &c, &self.quit,
        ];
        let menu = Menu::with_items(&items)?;
        self.tray = Some(
            TrayIconBuilder::new()
                .with_menu(Box::new(menu))
                .with_icon_templated(icon()?)
                .with_tooltip("TabDisplay")
                .build()?,
        );
        Ok(())
    }

    fn set_status(&self, s: &Status) {
        self.permission.set_enabled(*s == Status::NeedsPermission);
        self.status.set_text(match s {
            Status::Waiting(Tablet::None) => "Open TabDisplay on your tablet, or plug it in".to_string(),
            Status::Waiting(Tablet::Unauthorized) => "Tap Allow on your tablet".to_string(),
            Status::Waiting(Tablet::Stuck) => "Unplug the cable and plug it back in".to_string(),
            Status::Waiting(Tablet::Preparing) => "Setting up your tablet…".to_string(),
            Status::Waiting(Tablet::Ready) => "Tablet ready".to_string(),
            Status::Waiting(Tablet::Problem(p)) => format!("Tablet problem: {p}"),
            Status::NeedsPermission => "Allow Screen Recording to start".to_string(),
            Status::Starting => "Starting…".to_string(),
            Status::Streaming { replug: true, .. } => "Wi-Fi · replug the cable to use USB".to_string(),
            Status::Streaming { link, width, height, fps, .. } => format!("{link} · {width} × {height} · {fps} Hz"),
            Status::Failed(e) => format!("Retrying: {e}"),
        });
    }
}

/// A tablet outline, drawn here so there is no image file to ship.
fn icon() -> Result<Icon, Box<dyn Error>> {
    const N: i32 = 36;
    let mut px = vec![0u8; (N * N * 4) as usize];
    let inside = |x: i32, y: i32, l: i32, t: i32, r: i32, b: i32, rad: i32| {
        if x < l || x >= r || y < t || y >= b {
            return false;
        }
        let dx = (l + rad - x).max(x - (r - 1 - rad)).max(0);
        let dy = (t + rad - y).max(y - (b - 1 - rad)).max(0);
        dx * dx + dy * dy <= rad * rad
    };
    for y in 0..N {
        for x in 0..N {
            let frame = inside(x, y, 2, 6, 34, 30, 5) && !inside(x, y, 5, 9, 31, 27, 2);
            if frame || inside(x, y, 14, 22, 22, 24, 0) {
                px[((y * N + x) * 4 + 3) as usize] = 255;
            }
        }
    }
    Ok(Icon::from_rgba(px, N as u32, N as u32)?)
}

fn main() -> Result<(), Box<dyn Error>> {
    log!("TabDisplay {}", option_env!("TABDISPLAY_VERSION").unwrap_or(env!("CARGO_PKG_VERSION")));
    let mut settings = config::load();
    let mut token = config::token()?;

    let mut event_loop = EventLoopBuilder::<AppEvent>::with_user_event().build();
    #[cfg(target_os = "macos")]
    {
        use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};
        event_loop.set_activation_policy(ActivationPolicy::Accessory);
        // Starting must not take the keyboard away from what the user is doing.
        event_loop.set_activate_ignoring_other_apps(false);
    }
    let proxy = event_loop.create_proxy();
    let p = proxy.clone();
    MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
        let _ = p.send_event(AppEvent::Menu(e.id));
    })));

    let p = event_loop.create_proxy();
    let input = input::start(settings.touch, move |needed| {
        let _ = p.send_event(AppEvent::InputPermission(needed));
    });
    let on_wifi = Arc::new(AtomicBool::new(false));
    let w = on_wifi.clone();
    let control = controller::start(settings.clone(), input, move |s| {
        w.store(matches!(s, Status::Streaming { link: Link::Wifi, .. }), Ordering::Relaxed);
        let _ = proxy.send_event(AppEvent::Status(s));
    });
    let c = control.clone();
    let limits = HostConfig {
        token,
        max_in_flight: limit("TABDISPLAY_IN_FLIGHT", MAX_IN_FLIGHT),
        max_in_flight_wifi: limit("TABDISPLAY_IN_FLIGHT", MAX_IN_FLIGHT_WIFI),
        max_encoding: limit("TABDISPLAY_ENCODING", MAX_ENCODING),
    };
    let host = Host::new(limits, move |e| c.send(Msg::Host(e)));
    let usb = host
        .listen(Link::Usb, DEFAULT_PORT)
        .map_err(|e| format!("port {DEFAULT_PORT} is unavailable; is TabDisplay already running? ({e})"))
        .inspect_err(|e| log!("{e}"))?;
    let mut wifi = settings.wifi.then(|| Wifi::start(&host, &token)).flatten();
    let c = control.clone();
    let adb = Adb::start(usb.port(), token, settings.auto_connect, on_wifi, move |t| c.send(Msg::Tablet(t)));
    if adb.is_none() {
        control.send(Msg::Tablet(Tablet::Problem("Android platform-tools (adb) not found".into())));
    }

    let mut ui = Ui::new(&settings)?;
    event_loop.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        match event {
            Event::NewEvents(StartCause::Init) => {
                if let Err(e) = ui.show() {
                    log!("couldn't show the menu bar icon: {e}");
                }
                ui.set_status(&Status::Waiting(Tablet::None));
            }
            Event::UserEvent(AppEvent::Status(s)) => {
                log!("status: {s:?}");
                ui.set_status(&s);
            }
            Event::UserEvent(AppEvent::InputPermission(needed)) => ui.input_permission.set_enabled(needed),
            Event::UserEvent(AppEvent::Menu(id)) => {
                if id == *ui.quit.id() {
                    control.quit();
                    *flow = ControlFlow::Exit;
                    return;
                }
                if id == *ui.permission.id() {
                    return platform::open_screen_settings();
                }
                if id == *ui.input_permission.id() {
                    return platform::open_input_settings();
                }
                if id == *ui.connect.id() {
                    if let Some(a) = &adb {
                        a.connect_now();
                    }
                    return;
                }
                if id == *ui.forget.id() {
                    match config::new_token() {
                        Ok(t) => {
                            token = t;
                            host.set_token(token);
                            if let Some(a) = &adb {
                                a.set_token(token);
                            }
                            if let Some(w) = &mut wifi {
                                w.announce(&token);
                            }
                            log!("forgot all paired tablets");
                        }
                        Err(e) => log!("couldn't replace the pairing secret: {e}"),
                    }
                    return;
                }
                let old = settings.clone();
                let _ = ui.mode.clicked(&id, &mut settings.mode)
                    || ui.scale.clicked(&id, &mut settings.scale)
                    || ui.fps.clicked(&id, &mut settings.fps)
                    || ui.quality.clicked(&id, &mut settings.quality)
                    || ui.rotation.clicked(&id, &mut settings.rotation);
                settings.overlay = ui.overlay.is_checked();
                settings.auto_connect = ui.auto.is_checked();
                settings.wifi = ui.wifi.is_checked();
                settings.touch = ui.touch.is_checked();
                if settings.wifi != old.wifi {
                    wifi = settings.wifi.then(|| Wifi::start(&host, &token)).flatten();
                    if wifi.is_none() {
                        host.disconnect(Some(Link::Wifi));
                    }
                }
                if settings != old {
                    if let Some(a) = &adb {
                        a.set_auto(settings.auto_connect);
                    }
                    if let Err(e) = config::save(&settings) {
                        log!("couldn't save settings: {e}");
                    }
                    control.send(Msg::Settings(settings.clone()));
                }
            }
            _ => {}
        }
    });
}
