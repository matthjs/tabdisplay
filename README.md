# TabDisplay

Use an Android tablet as a fast second screen for your Mac, over USB-C or Wi-Fi.

- **A real extra monitor.** Arrange it in System Settings like any other, or mirror your main screen.
- **120 Hz** with hardware encoding and decoding. Frames are never queued: when something falls behind, TabDisplay skips to the newest picture.
- **An instant pointer.** The tablet draws the mouse pointer itself instead of waiting for the video, and follows a hovering pen without asking the Mac first.
- **Rotates with the tablet**, to a real portrait or landscape desktop.
- **Plug in and go.** The Mac app installs the tablet app, connects, and reconnects if the cable is bumped.
- **Wi-Fi without setup.** Plugging the cable in once pairs the tablet. After that it finds your Mac by itself, and moves to USB whenever you plug it in.
- **Encrypted**, over Wi-Fi and USB alike.
- **Touch and pen.** Tap, drag, scroll and right-click with your fingers, or draw with an S Pen with pressure and tilt.
- **Idle means idle.** When nothing on the screen changes, no video is sent. The tablet keeps its full refresh rate for 30 seconds after the last movement, so nothing stutters when you start again, and then slows down to save power.

Built and tested with a Galaxy Tab S9 on Android 16 and an Apple silicon Mac. Windows and Linux are planned.

## Speed

Measured on an M5 Pro Mac and a Galaxy Tab S9 in landscape, scrolling full-screen text at 2560 × 1600. Delay runs from a frame being ready on the Mac to the tablet showing it.

| | USB-C | Wi-Fi (5 GHz, strong signal) |
|---|---|---|
| Frames shown per second | 94–109 | about 105 |
| Typical delay | 21 ms | 27 ms |
| Delay for 95% of frames | under 28 ms | under 41 ms |

The pointer doesn't travel with the video, so it is faster (Android 13 or later):

| | USB-C | Wi-Fi |
|---|---|---|
| Mouse, still screen | about 14 ms | about 20 ms |
| Mouse, while scrolling full-screen text | 14–24 ms | 20–25 ms |
| Hovering pen, still screen | about 11 ms | about 11 ms |

- Pointer times include the tablet's display system, which takes about 5 ms more than the video times above count.
- Portrait is about 3 ms faster, because the tablet decodes it faster.
- The delay is measured in software up to the tablet's display system, so it leaves out the panel itself.
- Wi-Fi varies with the network, and the picture quality adapts to it. USB is steadier.
- When the whole picture changes at once, a USB 2 cable skips around 10 frames; a USB 3 cable should shorten that.

## Set up

You need macOS 14 or later on Apple silicon, Android 11 or later, and Android's platform-tools (`brew install android-platform-tools`).

1. Download `TabDisplay-mac.zip` from the [latest release](https://github.com/matthjs/tabdisplay/releases/latest) and move the app to Applications.
2. Open it. It isn't notarized by Apple, so the first time you have to allow it in **System Settings → Privacy & Security → Open Anyway**.
3. On the tablet, turn on **USB debugging** in Developer options. On Samsung tablets, turn off **Auto Blocker** first.
4. Connect the cable and tap **Allow** on the tablet.
5. Allow **Screen Recording** for TabDisplay on the Mac when asked.

The tablet is now paired. For Wi-Fi, connect both to the same network and open TabDisplay on the tablet. Wi-Fi doesn't need USB debugging, so you can turn that off and Auto Blocker back on until you next want to use the cable.

Everything else is in the menu bar icon: text size, refresh rate, quality, rotation lock and a performance display.

## Touch and pen

The first time you touch the tablet, macOS asks you to allow TabDisplay under **Accessibility** in the privacy settings. If you only want a display, turn off **Touch and S Pen** in the menu bar.

| On the tablet | On the Mac |
|---|---|
| Tap, double-tap | Click, double-click |
| Drag one finger | Drag |
| Hold, or tap with two fingers | Right-click |
| Move two fingers | Scroll, with momentum |
| Pen | Moves the pointer while hovering, draws with pressure and tilt |
| Pen with its side button held | Right-click |

Tablets only sense a pen up to about a centimeter away. If yours drops out for a moment while it moves, the pointer glides on and catches up when the pen is back.

Fingers are ignored while the pen is in use, so your palm can rest on the screen.

## Security

- Every connection is encrypted and authenticated with [Noise](https://noiseprotocol.org) (`NNpsk0`, AES-256-GCM), using a random secret that the Mac app hands to the tablet through `adb`. Only paired tablets can connect.
- The secret stays the same until you choose **Forget paired tablets**, which unpairs all of them.
- With **Allow Wi-Fi** on, TabDisplay listens on port 27271 and announces the Mac on the local network. Turn it off to accept USB only.
- With touch on, a paired tablet can control the Mac's pointer. It can't do that while touch is off.
- USB debugging gives a computer you approve broad control of the tablet. Turn it off when you don't need it.

## How it works

| Folder | What it does |
|---|---|
| `crates/core` | Protocol, encryption, sessions, gestures, flow control and statistics, shared by both ends |
| `crates/desktop` | The menu bar app: settings, tablet setup, session control |
| `crates/android` | Makes the core available to the tablet app |
| `native/macos` | Virtual display, screen capture, video encoding, and reading and controlling the pointer, in Swift |
| `android` | The tablet app, in Kotlin |

macOS has no public API for virtual displays, so TabDisplay uses the private `CGVirtualDisplay`. It also uses private calls to notice when the pointer changes shape. A macOS update could break either.

## Build

You need Xcode, Rust with the `aarch64-linux-android` target, JDK 17, and the Android SDK (platform 35) with an NDK.

```bash
scripts/build.sh
```

The results go in `dist/`. Run the tests with `cargo test`, check touch and pen with `swift scripts/input-test.swift`, and measure the stream with `swift scripts/motion-test.swift` while a tablet is connected; the results are in `~/Library/Logs/TabDisplay.log`.

Work happens on `dev`. Every push to `main` builds and publishes a release.

## License

[MIT](LICENSE)
