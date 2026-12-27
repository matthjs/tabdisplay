import AppKit
import CoreGraphics

@_silgen_name("CGCursorIsVisible") func cursorIsVisible() -> UInt32
// Private, like the virtual display. The seed changes whenever the pointer's
// shape does; reading it costs almost nothing, unlike reading the shape.
@_silgen_name("CGSCurrentCursorSeed") private func cursorSeed() -> Int32
@_silgen_name("CGSMainConnectionID") private func mainConnection() -> Int32
@_silgen_name("CGSGetCursorScale") private func cursorScale(_ connection: Int32, _ scale: UnsafeMutablePointer<Float>) -> Int32

/// Reports the pointer's position and shape, so the tablet can draw it without
/// waiting for the video.
final class PointerTracker {
    enum State: Int32 { case elsewhere = 0, visible = 1, hidden = 2 }

    private let display: CGDirectDisplayID
    private let streamWidth: CGFloat
    private let callbacks: StreamCallbacks
    private let done = DispatchSemaphore(value: 0)
    private let lock = NSLock()
    private var stopping = false

    init(display: CGDirectDisplayID, streamWidth: Int, callbacks: StreamCallbacks) {
        self.display = display
        self.streamWidth = CGFloat(streamWidth)
        self.callbacks = callbacks
        let t = Thread { [self] in
            run()
            done.signal()
        }
        t.name = "tabdisplay.pointer"
        t.qualityOfService = .userInteractive
        t.start()
    }

    /// No callback runs after this returns.
    func stop() {
        lock.withLock { stopping = true }
        done.wait()
    }

    private func run() {
        var bounds = CGRect.zero, boundsAge = 0
        var last: (CGPoint, State)?
        var seed: Int32?, scale: CGFloat = 0
        var image = [UInt8]()
        var movedAt = DispatchTime.now().uptimeNanoseconds
        var elsewhere = CGPoint.zero
        while !lock.withLock({ stopping }) {
            if boundsAge == 0 { bounds = CGDisplayBounds(display) }
            boundsAge = (boundsAge + 1) % 64
            if bounds.width > 0, let at = CGEvent(source: nil)?.location {
                let state: State = !bounds.contains(at) ? .elsewhere : cursorIsVisible() != 0 ? .visible : .hidden
                if state == .visible {
                    let now = cursorSeed()
                    let s = streamWidth / bounds.width
                    if now != seed || s != scale {
                        (seed, scale) = (now, s)
                        autoreleasepool { sendImage(s, &image) }
                    }
                }
                if state == .elsewhere, at != elsewhere {
                    // It may be on its way here.
                    elsewhere = at
                    movedAt = DispatchTime.now().uptimeNanoseconds
                }
                if last == nil || last!.1 != state || (state != .elsewhere && last!.0 != at) {
                    last = (at, state)
                    movedAt = DispatchTime.now().uptimeNanoseconds
                    callbacks.pointer(callbacks.context, Float((at.x - bounds.minX) / bounds.width),
                                      Float((at.y - bounds.minY) / bounds.height), state.rawValue)
                }
            }
            // Check often while it moves and rest when it doesn't.
            let away = last?.1 == .elsewhere
            let still = (DispatchTime.now().uptimeNanoseconds - movedAt) / 1_000_000
            usleep(still < 300 && !away ? 2_000 : still < 10_000 ? 8_000 : 25_000)
        }
    }

    private func sendImage(_ scale: CGFloat, _ previous: inout [UInt8]) {
        let cursor = NSCursor.currentSystem ?? .arrow
        var user: Float = 1
        if cursorScale(mainConnection(), &user) != 0 || !(1...8).contains(user) { user = 1 }
        // Never larger than the protocol allows.
        let size = cursor.image.size
        let k = min(scale * CGFloat(user), 256 / max(size.width, size.height, 1))
        let w = Int((size.width * k).rounded(.up)), h = Int((size.height * k).rounded(.up))
        guard w > 0, h > 0 else { return }
        var pixels = [UInt8](repeating: 0, count: w * h * 4)
        let drawn = pixels.withUnsafeMutableBytes { p -> Bool in
            guard let c = CGContext(data: p.baseAddress, width: w, height: h, bitsPerComponent: 8, bytesPerRow: w * 4,
                                    space: CGColorSpace(name: CGColorSpace.sRGB)!,
                                    bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue) else { return false }
            c.interpolationQuality = .high
            let g = NSGraphicsContext(cgContext: c, flipped: false)
            NSGraphicsContext.saveGraphicsState()
            NSGraphicsContext.current = g
            cursor.image.draw(in: NSRect(x: 0, y: 0, width: size.width * k, height: size.height * k))
            NSGraphicsContext.restoreGraphicsState()
            return true
        }
        guard drawn, pixels != previous else { return }
        previous = pixels
        let hot = cursor.hotSpot
        callbacks.pointerImage(callbacks.context, UInt32(w), UInt32(h), UInt32(max(0, hot.x * k)), UInt32(max(0, hot.y * k)),
                               pixels, pixels.count)
    }
}
