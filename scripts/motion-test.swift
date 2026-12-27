// Scrolls text on the TabDisplay monitor at its full refresh rate, to measure
// the stream under load. Run: swift scripts/motion-test.swift [seconds]
import AppKit
import QuartzCore

let seconds = CommandLine.arguments.dropFirst().first.flatMap(Double.init) ?? 15
let app = NSApplication.shared
// Never takes the keyboard, so the Mac stays usable during a test.
app.setActivationPolicy(.prohibited)
guard let screen = NSScreen.screens.first(where: { $0.localizedName.contains("TabDisplay") }) else {
    print("no TabDisplay monitor found")
    exit(1)
}

final class Pattern: NSView {
    var frames = 0
    private let text = CALayer()
    private var link: CADisplayLink?

    func run() {
        wantsLayer = true
        layer!.backgroundColor = NSColor.white.cgColor
        let line = "The quick brown fox jumps over the lazy dog 0123456789 {}[]();  "
        let size = NSSize(width: bounds.width, height: bounds.height * 2)
        let image = NSImage(size: size, flipped: true) { _ in
            for i in 0..<Int(size.height / 16) {
                let color = NSColor(hue: CGFloat(i % 12) / 12, saturation: 0.8, brightness: 0.5, alpha: 1)
                String(repeating: line, count: 4).dropFirst(i % 40).description.draw(
                    at: NSPoint(x: 0, y: i * 16),
                    withAttributes: [.font: NSFont.monospacedSystemFont(ofSize: 12, weight: .regular), .foregroundColor: color])
            }
            return true
        }
        text.contents = image.layerContents(forContentsScale: window!.backingScaleFactor)
        text.contentsScale = window!.backingScaleFactor
        text.anchorPoint = .zero
        text.bounds = CGRect(origin: .zero, size: size)
        layer!.addSublayer(text)
        link = displayLink(target: self, selector: #selector(tick))
        link!.preferredFrameRateRange = CAFrameRateRange(minimum: 120, maximum: 120, preferred: 120)
        link!.add(to: .main, forMode: .common)
    }

    @objc func tick() {
        frames += 1
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        text.position = CGPoint(x: 0, y: -CGFloat((frames * 4) % Int(bounds.height)))
        CATransaction.commit()
    }
}

let window = NSWindow(contentRect: screen.frame, styleMask: .borderless, backing: .buffered, defer: false)
let view = Pattern(frame: NSRect(origin: .zero, size: screen.frame.size))
window.contentView = view
window.level = .floating
window.ignoresMouseEvents = true
window.setFrame(screen.frame, display: true)
window.orderFrontRegardless()
view.run()
DispatchQueue.main.asyncAfter(deadline: .now() + seconds) {
    print("drew \(Int(Double(view.frames) / seconds)) frames per second")
    exit(0)
}
app.run()
