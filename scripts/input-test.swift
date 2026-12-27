// Shows on the TabDisplay monitor what a Mac app receives from the tablet, and
// prints it. Run: swift scripts/input-test.swift [seconds]
import AppKit

setbuf(stdout, nil)
let seconds = CommandLine.arguments.dropFirst().first.flatMap(Double.init) ?? 30
let app = NSApplication.shared
// Never takes the keyboard, so the Mac stays usable during a test.
app.setActivationPolicy(.prohibited)
guard let screen = NSScreen.screens.first(where: { $0.localizedName.contains("TabDisplay") }) else {
    print("no TabDisplay monitor found")
    exit(1)
}

final class Canvas: NSView {
    private var dots: [(NSPoint, CGFloat)] = []
    private var counts: [String: Int] = [:]
    private var pressures: Set<Int> = []
    private var scrolled = NSPoint.zero
    override var isFlipped: Bool { true }
    override func acceptsFirstMouse(for _: NSEvent?) -> Bool { true }

    private func note(_ what: String, _ e: NSEvent) {
        let p = convert(e.locationInWindow, from: nil)
        counts[what, default: 0] += 1
        let pen = e.type != .scrollWheel && e.subtype == .tabletPoint
        if pen, e.type != .mouseMoved { pressures.insert(Int(e.pressure * 1000)) }
        if what != "drag" && what != "move" || counts[what]! % 20 == 1 {
            print(String(format: "%@ %.0f,%.0f%@", what, p.x, p.y, pen ? String(
                format: " pen pressure %.2f tilt %.2f,%.2f", e.pressure, e.tilt.x, e.tilt.y) : ""))
        }
        if what == "drag" || what == "down" { dots.append((p, pen ? max(1, CGFloat(e.pressure) * 24) : 6)) }
        needsDisplay = true
    }

    override func mouseDown(with e: NSEvent) { note("down", e); if e.clickCount > 1 { print("  click count \(e.clickCount)") } }
    override func mouseDragged(with e: NSEvent) { note("drag", e) }
    override func mouseUp(with e: NSEvent) { note("up", e) }
    override func rightMouseDown(with e: NSEvent) { note("right down", e) }
    override func rightMouseUp(with e: NSEvent) { note("right up", e) }
    override func mouseMoved(with e: NSEvent) { note("move", e) }
    override func scrollWheel(with e: NSEvent) {
        scrolled.x += e.scrollingDeltaX
        scrolled.y += e.scrollingDeltaY
        counts[e.momentumPhase.isEmpty ? "scroll" : "momentum", default: 0] += 1
        needsDisplay = true
    }

    func summary() -> String {
        let c = counts.sorted { $0.key < $1.key }.map { "\($0.key) \($0.value)" }.joined(separator: " · ")
        return "\(c)\nscrolled \(Int(scrolled.x)),\(Int(scrolled.y)) · \(pressures.count) pressure levels"
    }

    override func draw(_: NSRect) {
        NSColor.white.setFill()
        bounds.fill()
        NSColor.black.setFill()
        for (p, d) in dots { NSBezierPath(ovalIn: NSRect(x: p.x - d / 2, y: p.y - d / 2, width: d, height: d)).fill() }
        ("Tap, hold, drag, scroll with two fingers, or draw with the pen\n" + summary()).draw(
            at: NSPoint(x: 24, y: 24), withAttributes: [.font: NSFont.systemFont(ofSize: 18), .foregroundColor: NSColor.darkGray])
    }
}

// Proximity goes to the active app only, so watch for it system-wide.
NSEvent.addGlobalMonitorForEvents(matching: .tabletProximity) { print("pen near: \($0.isEnteringProximity)") }
NSEvent.addLocalMonitorForEvents(matching: .tabletProximity) { print("pen near: \($0.isEnteringProximity)"); return $0 }

let window = NSWindow(contentRect: screen.frame, styleMask: .borderless, backing: .buffered, defer: false)
let canvas = Canvas(frame: NSRect(origin: .zero, size: screen.frame.size))
canvas.addTrackingArea(NSTrackingArea(rect: .zero, options: [.mouseMoved, .activeAlways, .inVisibleRect], owner: canvas))
window.contentView = canvas
window.level = .floating
window.acceptsMouseMovedEvents = true
window.setFrame(screen.frame, display: true)
window.orderFrontRegardless()
DispatchQueue.main.asyncAfter(deadline: .now() + seconds) {
    print(canvas.summary())
    exit(0)
}
app.run()
