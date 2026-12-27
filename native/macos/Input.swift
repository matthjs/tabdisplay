import AppKit
import CoreGraphics

/// Moves the pointer, clicks, scrolls and draws on behalf of the tablet.
enum Input {
    private static let source: CGEventSource? = {
        let s = CGEventSource(stateID: .hidSystemState)
        // By default macOS ignores the real mouse and keyboard for a quarter of
        // a second after every event we post.
        s?.localEventsSuppressionInterval = 0
        return s
    }()

    private static let penDevice: Int64 = 0x7464
    private static let tabletPoint: Int64 = 1
    private static var remainder = CGPoint.zero

    private static func place(_ display: CGDirectDisplayID, _ x: Float, _ y: Float) -> CGPoint {
        let o = CGDisplayBounds(display).origin
        return CGPoint(x: o.x + CGFloat(x), y: o.y + CGFloat(y))
    }

    struct Pen {
        let pressure: Float, tiltX: Float, tiltY: Float
    }

    /// kind: 0 move, 1 down, 2 drag, 3 up. button: 0 left, 1 right.
    static func pointer(_ display: CGDirectDisplayID, kind: Int32, button: Int32, x: Float, y: Float, clicks: Int32, pen: Pen?) {
        let right = button == 1
        let type: CGEventType
        switch kind {
        case 1: type = right ? .rightMouseDown : .leftMouseDown
        case 2: type = right ? .rightMouseDragged : .leftMouseDragged
        case 3: type = right ? .rightMouseUp : .leftMouseUp
        default: type = .mouseMoved
        }
        guard let e = CGEvent(mouseEventSource: source, mouseType: type, mouseCursorPosition: place(display, x, y),
                              mouseButton: right ? .right : .left) else { return }
        e.setIntegerValueField(.mouseEventClickState, value: Int64(clicks))
        if cursorIsVisible() == 0 {
            // macOS hides the pointer while you type, and only a move over some
            // distance brings it back. Only then: a distance also shifts where
            // the event lands, so the next one has to put it right.
            e.setDoubleValueField(.mouseEventDeltaX, value: 1)
        }
        if let pen {
            // What a drawing tablet sends, so apps read pressure and tilt.
            e.setIntegerValueField(.mouseEventSubtype, value: tabletPoint)
            e.setDoubleValueField(.mouseEventPressure, value: Double(pen.pressure))
            e.setDoubleValueField(.tabletEventPointPressure, value: Double(pen.pressure))
            e.setDoubleValueField(.tabletEventTiltX, value: Double(pen.tiltX))
            e.setDoubleValueField(.tabletEventTiltY, value: Double(pen.tiltY))
            e.setIntegerValueField(.tabletEventDeviceID, value: penDevice)
            e.setIntegerValueField(.tabletEventPointButtons, value: kind == 1 || kind == 2 ? (right ? 2 : 1) : 0)
        }
        e.post(tap: .cghidEventTap)
    }

    static func proximity(near: Bool, eraser: Bool) {
        guard let e = CGEvent(source: source) else { return }
        e.type = .tabletProximity
        e.setIntegerValueField(.tabletProximityEventEnterProximity, value: near ? 1 : 0)
        e.setIntegerValueField(.tabletProximityEventPointerType, value: eraser ? 3 : 1)
        e.setIntegerValueField(.tabletProximityEventDeviceID, value: penDevice)
        e.setIntegerValueField(.tabletProximityEventPointerID, value: eraser ? 2 : 1)
        e.setIntegerValueField(.tabletProximityEventSystemTabletID, value: penDevice)
        // Device ID, position, buttons, tilt and pressure.
        e.setIntegerValueField(.tabletProximityEventCapabilityMask, value: 0x0001 | 0x0002 | 0x0004 | 0x0040 | 0x0080 | 0x0400)
        e.post(tap: .cghidEventTap)
    }

    /// phase: 0 began, 1 changed, 2 ended, then the same three for momentum.
    static func scroll(dx: Float, dy: Float, phase: Int32) {
        if phase == 0 { remainder = .zero }
        // Whole pixels go out; the rest is kept, so slow scrolling isn't lost.
        let x = remainder.x + CGFloat(dx), y = remainder.y + CGFloat(dy)
        let ix = x.rounded(.towardZero), iy = y.rounded(.towardZero)
        remainder = CGPoint(x: x - ix, y: y - iy)
        guard let e = CGEvent(scrollWheelEvent2Source: source, units: .pixel, wheelCount: 2,
                              wheel1: Int32(iy), wheel2: Int32(ix), wheel3: 0) else { return }
        e.setIntegerValueField(.scrollWheelEventIsContinuous, value: 1)
        let scrolling: [Int64] = [1, 2, 4, 0, 0, 0], momentum: [Int64] = [0, 0, 0, 1, 2, 3]
        e.setIntegerValueField(.scrollWheelEventScrollPhase, value: scrolling[Int(phase)])
        e.setIntegerValueField(.scrollWheelEventMomentumPhase, value: momentum[Int(phase)])
        e.post(tap: .cghidEventTap)
    }
}

@_cdecl("td_input_permission")
func inputPermission(ask: Bool) -> Bool {
    CGPreflightPostEventAccess() || (ask && CGRequestPostEventAccess())
}

@_cdecl("td_open_input_settings")
func openInputSettings() {
    if let u = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility") {
        NSWorkspace.shared.open(u)
    }
}

@_cdecl("td_display_size")
func displaySize(_ display: UInt32, _ w: UnsafeMutablePointer<Float>, _ h: UnsafeMutablePointer<Float>) {
    let b = CGDisplayBounds(display)
    w.pointee = Float(b.width)
    h.pointee = Float(b.height)
}

@_cdecl("td_input_pointer")
func inputPointer(
    display: UInt32, kind: Int32, button: Int32, x: Float, y: Float, clicks: Int32,
    isPen: Bool, pressure: Float, tiltX: Float, tiltY: Float
) {
    Input.pointer(display, kind: kind, button: button, x: x, y: y, clicks: clicks,
                  pen: isPen ? .init(pressure: pressure, tiltX: tiltX, tiltY: tiltY) : nil)
}

@_cdecl("td_input_proximity")
func inputProximity(near: Bool, eraser: Bool) { Input.proximity(near: near, eraser: eraser) }

@_cdecl("td_input_scroll")
func inputScroll(dx: Float, dy: Float, phase: Int32) { Input.scroll(dx: dx, dy: dy, phase: phase) }
