import CoreMedia
import Foundation
import ScreenCaptureKit

/// Callbacks into Rust. `context` stays valid until `td_stream_stop` returns.
struct StreamCallbacks {
    let context: UnsafeMutableRawPointer?
    let begin: @convention(c) (UnsafeMutableRawPointer?, Bool) -> Bool
    let skipped: @convention(c) (UnsafeMutableRawPointer?) -> Void
    /// data (null if the frame was dropped), length, keyframe, age in µs, parameter sets, their length
    let packet: @convention(c) (
        UnsafeMutableRawPointer?, UnsafePointer<UInt8>?, Int, Bool, UInt64, UnsafePointer<UInt8>?, Int) -> Void
    let failed: @convention(c) (UnsafeMutableRawPointer?, Int32) -> Void
    /// x and y from 0 to 1, `PointerTracker.State`
    let pointer: @convention(c) (UnsafeMutableRawPointer?, Float, Float, Int32) -> Void
    /// width, height, hot spot, premultiplied RGBA, length
    let pointerImage: @convention(c) (
        UnsafeMutableRawPointer?, UInt32, UInt32, UInt32, UInt32, UnsafePointer<UInt8>?, Int) -> Void
}

/// Captures one display and encodes it. All state lives on `queue`.
final class Stream: NSObject, SCStreamOutput, SCStreamDelegate {
    private struct Frame {
        let image: CVPixelBuffer
        let captured: CMTime
    }

    private let queue = DispatchQueue(label: "tabdisplay.stream", qos: .userInteractive)
    private let callbacks: StreamCallbacks
    private let encoder: Encoder
    private var capture: SCStream?
    /// Only if the tablet draws the pointer; otherwise it is in the video.
    private var pointer: PointerTracker?
    private let separatePointer: Bool
    private var stopped = false
    private var wantsKeyframe = true
    /// Newest frame that had to wait for a free slot.
    private var held: Frame?
    private var last: CVPixelBuffer?
    private var lastEncoded = DispatchTime.now()
    /// Least time between frames, if this class has to limit the rate.
    private var minimumGap: DispatchTimeInterval?
    private var paceTimerRunning = false
    private var refineTimerRunning = false
    private var refinements = 0
    private var activity: NSObjectProtocol?

    /// Fast motion is compressed harder. Once the picture has been still this
    /// long, it is sent again so text settles to full sharpness.
    private static let refineAfter = DispatchTimeInterval.milliseconds(100)
    private static let maxRefinements = 3

    init?(width: Int, height: Int, fps: Int, bitrate: Int, separatePointer: Bool, callbacks: StreamCallbacks) {
        guard let e = Encoder(width: Int32(width), height: Int32(height), fps: fps, bitrate: bitrate) else { return nil }
        encoder = e
        self.separatePointer = separatePointer
        self.callbacks = callbacks
        super.init()
    }

    /// Returns 0 or an error code.
    func start(display id: CGDirectDisplayID, width: Int, height: Int, fps: Int) -> Int32 {
        let ready = DispatchSemaphore(value: 0)
        let result = Result32()
        Task.detached(priority: .userInitiated) { [self] in
            do {
                try await begin(id, width, height, fps)
            } catch {
                result.value = Int32(truncatingIfNeeded: (error as NSError).code)
                if result.value == 0 { result.value = -1 }
            }
            ready.signal()
        }
        return ready.wait(timeout: .now() + 6) == .success ? result.value : -2
    }

    private final class Result32: @unchecked Sendable { var value: Int32 = 0 }

    private func begin(_ id: CGDirectDisplayID, _ width: Int, _ height: Int, _ fps: Int) async throws {
        var target: SCDisplay?
        for _ in 0..<25 {
            // A display that was just created takes a moment to be listed.
            let content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true)
            target = content.displays.first { $0.displayID == id }
            if target != nil { break }
            try await Task.sleep(for: .milliseconds(80))
        }
        guard let target else { throw NSError(domain: "TabDisplay", code: -3) }
        let c = SCStreamConfiguration()
        c.width = width
        c.height = height
        if (CGDisplayCopyDisplayMode(id)?.refreshRate ?? 0) > Double(fps) * 1.5 {
            // The tablet's screen runs faster than needed on purpose. Given a
            // limit, macOS would hold every frame back, so apply it here.
            let gap = DispatchTimeInterval.microseconds(1_000_000 / fps * (fps >= 120 ? 75 : 97) / 100)
            queue.sync { minimumGap = gap }
            c.minimumFrameInterval = .zero
        } else {
            // The exact interval would lose frames that arrive a hair early.
            c.minimumFrameInterval = CMTime(value: 1, timescale: CMTimeScale(fps >= 120 ? fps * 2 : fps + 2))
        }
        // The encoder's native format, so nothing has to be converted.
        c.pixelFormat = kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
        c.colorMatrix = CGDisplayStream.yCbCrMatrix_ITU_R_709_2
        c.colorSpaceName = CGColorSpace.sRGB
        c.queueDepth = 8
        c.showsCursor = !separatePointer
        c.scalesToFit = true
        c.capturesAudio = false
        let s = SCStream(filter: SCContentFilter(display: target, excludingWindows: []), configuration: c, delegate: self)
        try s.addStreamOutput(self, type: .screen, sampleHandlerQueue: queue)
        try await s.startCapture()
        let abandoned = queue.sync { () -> Bool in
            if !stopped {
                capture = s
                if separatePointer { pointer = PointerTracker(display: id, streamWidth: width, callbacks: callbacks) }
                activity = ProcessInfo.processInfo.beginActivity(
                    options: [.userInitiatedAllowingIdleSystemSleep, .latencyCritical], reason: "Streaming to tablet")
            }
            return stopped
        }
        if abandoned { try? await s.stopCapture() }
    }

    func stop() {
        let s = queue.sync { () -> SCStream? in
            stopped = true
            held = nil
            last = nil
            if let activity { ProcessInfo.processInfo.endActivity(activity) }
            activity = nil
            defer { capture = nil }
            return capture
        }
        pointer?.stop()
        pointer = nil
        if let s {
            let done = DispatchSemaphore(value: 0)
            s.stopCapture { _ in done.signal() }
            _ = done.wait(timeout: .now() + 2)
        }
        encoder.finish()
    }

    /// A slot opened up: send the held frame, if there is one.
    func slotFree() {
        queue.async { [self] in
            guard !stopped, let f = held, callbacks.begin(callbacks.context, true) else { return }
            held = nil
            encode(f)
        }
    }

    func setBitrate(_ bitrate: Int) {
        queue.async { [self] in
            if !stopped { encoder.setBitrate(bitrate) }
        }
    }

    /// Resends the current picture as a keyframe, even if nothing is moving.
    func keyframe() {
        queue.async { [self] in
            wantsKeyframe = true
            resend()
        }
    }

    func stream(_: SCStream, didOutputSampleBuffer sample: CMSampleBuffer, of _: SCStreamOutputType) {
        guard !stopped, let image = CMSampleBufferGetImageBuffer(sample),
              let info = (CMSampleBufferGetSampleAttachmentsArray(sample, createIfNecessary: false)
                  as? [[SCStreamFrameInfo: Any]])?.first,
              let raw = info[.status] as? Int, SCFrameStatus(rawValue: raw) == .complete
        else { return }
        // The timestamp is when the frame is due on screen, which can be a few
        // milliseconds ahead. Count from when it reached us, if that's earlier.
        let f = Frame(image: image, captured: min(
            CMSampleBufferGetPresentationTimeStamp(sample), CMClockGetTime(CMClockGetHostTimeClock())))
        if held != nil {
            held = nil
            callbacks.skipped(callbacks.context)
        }
        refinements = 0
        if let minimumGap, .now() < lastEncoded + minimumGap {
            held = f
            pace(until: lastEncoded + minimumGap)
            return
        }
        if callbacks.begin(callbacks.context, false) { encode(f) } else { held = f }
    }

    func stream(_: SCStream, didStopWithError error: Error) {
        queue.async { [self] in
            guard !stopped else { return }
            callbacks.failed(callbacks.context, Int32(truncatingIfNeeded: (error as NSError).code))
        }
    }

    private func encode(_ f: Frame) {
        last = f.image
        lastEncoded = .now()
        let key = wantsKeyframe
        wantsKeyframe = false
        let cb = callbacks
        // Encode time, not capture time: it always increases, even for resends.
        encoder.encode(f.image, at: CMClockGetTime(CMClockGetHostTimeClock()), keyframe: key) { p in
            guard let p else { return cb.packet(cb.context, nil, 0, false, 0, nil, 0) }
            let age = CMTimeSubtract(CMClockGetTime(CMClockGetHostTimeClock()), f.captured).seconds
            p.parameterSets.withUnsafeBufferPointer { sets in
                cb.packet(cb.context, p.data.bindMemory(to: UInt8.self).baseAddress, p.data.count, p.keyframe,
                          UInt64(max(0, age) * 1e6), sets.baseAddress, sets.count)
            }
        }
        scheduleRefinement()
    }

    /// Sends the held frame once the next one is due.
    private func pace(until: DispatchTime) {
        guard !paceTimerRunning else { return }
        paceTimerRunning = true
        queue.asyncAfter(deadline: until) { [weak self] in
            self?.paceTimerRunning = false
            self?.slotFree()
        }
    }

    private func resend() {
        guard !stopped, held == nil, let last, callbacks.begin(callbacks.context, true) else { return }
        encode(Frame(image: last, captured: CMClockGetTime(CMClockGetHostTimeClock())))
    }

    private func scheduleRefinement() {
        guard !refineTimerRunning, refinements < Self.maxRefinements else { return }
        refineTimerRunning = true
        queue.asyncAfter(deadline: .now() + Self.refineAfter) { [weak self] in
            guard let self else { return }
            refineTimerRunning = false
            guard !stopped else { return }
            if DispatchTime.now() >= lastEncoded + Self.refineAfter {
                refinements += 1
                resend()
            }
            scheduleRefinement()
        }
    }
}
