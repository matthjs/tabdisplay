import CoreGraphics
import Foundation

/// A monitor that exists only in software. macOS treats it like a real one.
final class VirtualDisplay {
    private let display: CGVirtualDisplay

    init?(name: String, millimeters: CGSize) {
        guard NSClassFromString("CGVirtualDisplay") != nil else { return nil }
        let d = CGVirtualDisplayDescriptor()
        d.queue = DispatchQueue(label: "tabdisplay.virtual-display")
        d.name = name
        // Square, so the same display can switch between landscape and portrait.
        d.maxPixelsWide = 4096
        d.maxPixelsHigh = 4096
        d.sizeInMillimeters = millimeters
        // Fixed identity, so macOS remembers where the user arranged it.
        d.vendorID = 0x7464
        d.productID = 0x0001
        d.serialNum = 1
        guard let v = CGVirtualDisplay(descriptor: d) else { return nil }
        display = v
    }

    /// Switches to a desktop of `points` drawn into `pixels`. Returns the
    /// display's ID once that mode is active, or 0.
    func configure(pixels: (Int, Int), points: (Int, Int), hz: Double) -> CGDirectDisplayID {
        let hiDPI = pixels.0 != points.0
        let s = CGVirtualDisplaySettings()
        s.hiDPI = hiDPI ? 1 : 0
        var modes = [CGVirtualDisplayMode(width: UInt32(pixels.0), height: UInt32(pixels.1), refreshRate: hz)]
        if hiDPI {
            modes.append(CGVirtualDisplayMode(width: UInt32(points.0), height: UInt32(points.1), refreshRate: hz))
        }
        s.modes = modes
        guard display.apply(s) else { return 0 }
        let id = display.displayID
        // The window server publishes new modes shortly after `apply` returns.
        for _ in 0..<100 {
            if let mode = Self.find(id, pixels, points) {
                if CGDisplayIsInMirrorSet(id) != 0 { Self.stopMirroring(id) }
                if Self.matches(CGDisplayCopyDisplayMode(id), pixels, points) { return id }
                CGDisplaySetDisplayMode(id, mode, nil)
            }
            usleep(20_000)
        }
        return 0
    }

    private static func matches(_ m: CGDisplayMode?, _ px: (Int, Int), _ pt: (Int, Int)) -> Bool {
        guard let m else { return false }
        return m.width == pt.0 && m.height == pt.1 && m.pixelWidth == px.0 && m.pixelHeight == px.1
    }

    private static func find(_ id: CGDirectDisplayID, _ px: (Int, Int), _ pt: (Int, Int)) -> CGDisplayMode? {
        let options = [kCGDisplayShowDuplicateLowResolutionModes: true] as CFDictionary
        let modes = CGDisplayCopyAllDisplayModes(id, options) as? [CGDisplayMode] ?? []
        return modes.first { matches($0, px, pt) }
    }

    private static func stopMirroring(_ id: CGDirectDisplayID) {
        var c: CGDisplayConfigRef?
        guard CGBeginDisplayConfiguration(&c) == .success, let c else { return }
        CGConfigureDisplayMirrorOfDisplay(c, id, kCGNullDirectDisplay)
        CGCompleteDisplayConfiguration(c, .forSession)
    }
}
