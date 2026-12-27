# TabDisplay

Use an Android tablet as a fast second screen for your Mac over USB-C.

- **A real extra monitor.** Arrange it in System Settings like any other, or mirror your main screen.
- **120 Hz** with hardware encoding and decoding. Frames are never queued: when something falls behind, TabDisplay skips to the newest picture.
- **Rotates with the tablet**, to a real portrait or landscape desktop.
- **Plug in and go.** The Mac app installs the tablet app, connects, and reconnects if the cable is bumped.
- **Idle means idle.** When nothing on the screen changes, no video is sent.

Built and tested with a Galaxy Tab S9 on Android 16 and an Apple silicon Mac. Windows, Linux, touch, pen and Wi-Fi are planned.

## Speed

Measured on an M5 Pro Mac and a Galaxy Tab S9, scrolling full-screen text at 2560 × 1600:

| | |
|---|---|
| Frame rate | 117–118 fps |
| Delay, from a frame being ready on the Mac to the tablet showing it | 17.5 ms typical, under 20 ms for 95% of frames |

About 8 ms of that is encoding and 6 ms decoding. The delay is measured in software up to the tablet's display system, so it leaves out the panel itself. When the whole picture changes at once, a USB 2 cable skips around 10 frames; a USB 3 cable should shorten that.

## Set up

You need macOS 14 or later on Apple silicon, Android 11 or later, and Android's platform-tools (`brew install android-platform-tools`).

1. Download `TabDisplay-mac.zip` from the [latest release](https://github.com/matthjs/tabdisplay/releases/latest) and move the app to Applications.
2. Open it. It isn't notarized by Apple, so the first time you have to allow it in **System Settings → Privacy & Security → Open Anyway**.
3. On the tablet, turn on **USB debugging** in Developer options. On Samsung tablets, turn off **Auto Blocker** first.
4. Connect the cable and tap **Allow** on the tablet.
5. Allow **Screen Recording** for TabDisplay on the Mac when asked.

Everything else is in the menu bar icon: text size, refresh rate, quality, rotation lock and a performance display.

## Security

- The stream only uses the loopback address at each end of the USB cable, so it can't be reached from the network.
- The tablet proves itself with a random secret that the Mac app hands over through `adb`. The secret is sent as is over the loopback connection, so don't rely on it if you have untrusted apps on the tablet.
- USB debugging gives a computer you approve broad control of the tablet. Turn it off when you don't need it.

## How it works

| Folder | What it does |
|---|---|
| `crates/core` | Protocol, sessions, flow control and statistics, shared by both ends |
| `crates/desktop` | The menu bar app: settings, tablet setup, session control |
| `crates/android` | Makes the core available to the tablet app |
| `native/macos` | Virtual display, screen capture and video encoding, in Swift |
| `android` | The tablet app, in Kotlin |

macOS has no public API for virtual displays, so TabDisplay uses the private `CGVirtualDisplay`. A macOS update could break it.

## Build

You need Xcode, Rust with the `aarch64-linux-android` target, JDK 17, and the Android SDK (platform 35) with an NDK.

```bash
scripts/build.sh
```

The results go in `dist/`. Run the tests with `cargo test`, and measure the stream with `swift scripts/motion-test.swift` while a tablet is connected; the results are in `~/Library/Logs/TabDisplay.log`.

Work happens on `dev`. Every push to `main` builds and publishes a release.

## License

[MIT](LICENSE)
