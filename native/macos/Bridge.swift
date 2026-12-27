// The C interface that the Rust desktop app calls. Every function here is
// called from the controller thread, except `td_stream_slot_free` and
// `td_stream_set_bitrate`, which only add work to the stream's own queue.
import AppKit
import CoreGraphics

private func object<T: AnyObject>(_ p: UnsafeMutableRawPointer) -> T {
    Unmanaged<T>.fromOpaque(p).takeUnretainedValue()
}

@_cdecl("td_display_create")
func displayCreate(widthMM: Double, heightMM: Double) -> UnsafeMutableRawPointer? {
    VirtualDisplay(name: "TabDisplay", millimeters: CGSize(width: widthMM, height: heightMM))
        .map { Unmanaged.passRetained($0).toOpaque() }
}

@_cdecl("td_display_configure")
func displayConfigure(_ p: UnsafeMutableRawPointer, pxW: UInt32, pxH: UInt32, ptW: UInt32, ptH: UInt32, hz: Double) -> UInt32 {
    let d: VirtualDisplay = object(p)
    return d.configure(pixels: (Int(pxW), Int(pxH)), points: (Int(ptW), Int(ptH)), hz: hz)
}

@_cdecl("td_display_destroy")
func displayDestroy(_ p: UnsafeMutableRawPointer) {
    Unmanaged<VirtualDisplay>.fromOpaque(p).release()
}

@_cdecl("td_main_display")
func mainDisplay(_ width: UnsafeMutablePointer<UInt32>, _ height: UnsafeMutablePointer<UInt32>) -> UInt32 {
    let id = CGMainDisplayID()
    let m = CGDisplayCopyDisplayMode(id)
    width.pointee = UInt32(m?.pixelWidth ?? CGDisplayPixelsWide(id))
    height.pointee = UInt32(m?.pixelHeight ?? CGDisplayPixelsHigh(id))
    return id
}

@_cdecl("td_screen_permission")
func screenPermission(ask: Bool) -> Bool {
    CGPreflightScreenCaptureAccess() || (ask && CGRequestScreenCaptureAccess())
}

@_cdecl("td_open_screen_settings")
func openScreenSettings() {
    if let u = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture") {
        NSWorkspace.shared.open(u)
    }
}

@_cdecl("td_stream_start")
func streamStart(
    display: UInt32, width: UInt32, height: UInt32, fps: UInt32, bitrate: UInt32, separatePointer: Bool,
    context: UnsafeMutableRawPointer?,
    begin: @escaping @convention(c) (UnsafeMutableRawPointer?, Bool) -> Bool,
    skipped: @escaping @convention(c) (UnsafeMutableRawPointer?) -> Void,
    packet: @escaping @convention(c) (
        UnsafeMutableRawPointer?, UnsafePointer<UInt8>?, Int, Bool, UInt64, UnsafePointer<UInt8>?, Int) -> Void,
    failed: @escaping @convention(c) (UnsafeMutableRawPointer?, Int32) -> Void,
    pointer: @escaping @convention(c) (UnsafeMutableRawPointer?, Float, Float, Int32) -> Void,
    pointerImage: @escaping @convention(c) (
        UnsafeMutableRawPointer?, UInt32, UInt32, UInt32, UInt32, UnsafePointer<UInt8>?, Int) -> Void,
    error: UnsafeMutablePointer<Int32>
) -> UnsafeMutableRawPointer? {
    let cb = StreamCallbacks(context: context, begin: begin, skipped: skipped, packet: packet, failed: failed,
                             pointer: pointer, pointerImage: pointerImage)
    guard let s = Stream(width: Int(width), height: Int(height), fps: Int(fps), bitrate: Int(bitrate),
                         separatePointer: separatePointer, callbacks: cb)
    else {
        error.pointee = -4
        return nil
    }
    error.pointee = s.start(display: display, width: Int(width), height: Int(height), fps: Int(fps))
    if error.pointee != 0 {
        s.stop()
        return nil
    }
    return Unmanaged.passRetained(s).toOpaque()
}

@_cdecl("td_stream_slot_free")
func streamSlotFree(_ p: UnsafeMutableRawPointer) { (object(p) as Stream).slotFree() }

@_cdecl("td_stream_set_bitrate")
func streamSetBitrate(_ p: UnsafeMutableRawPointer, bitrate: UInt32) { (object(p) as Stream).setBitrate(Int(bitrate)) }

@_cdecl("td_stream_keyframe")
func streamKeyframe(_ p: UnsafeMutableRawPointer) { (object(p) as Stream).keyframe() }

@_cdecl("td_stream_stop")
func streamStop(_ p: UnsafeMutableRawPointer) {
    let s = Unmanaged<Stream>.fromOpaque(p).takeRetainedValue()
    s.stop()
}
