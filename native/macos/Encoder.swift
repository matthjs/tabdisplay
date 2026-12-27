import CoreMedia
import Foundation
import VideoToolbox

struct Packet {
    let data: UnsafeRawBufferPointer
    let keyframe: Bool
    /// Annex B VPS/SPS/PPS, on keyframes only.
    let parameterSets: [UInt8]
}

/// Apple's hardware HEVC encoder, set up for the shortest possible delay.
final class Encoder {
    private let session: VTCompressionSession

    init?(width: Int32, height: Int32, fps: Int, bitrate: Int) {
        // `EnableLowLatencyRateControl` is deliberately not used: measured at
        // 2560x1600@120 it had a worse 95th percentile (37 ms against 13 ms).
        let spec = [kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder: true] as CFDictionary
        var s: VTCompressionSession?
        guard VTCompressionSessionCreate(
            allocator: nil, width: width, height: height, codecType: kCMVideoCodecType_HEVC,
            encoderSpecification: spec, imageBufferAttributes: nil, compressedDataAllocator: nil,
            outputCallback: nil, refcon: nil, compressionSessionOut: &s) == noErr, let s else { return nil }
        session = s
        let properties: [CFString: Any] = [
            // Not a mistake: with `RealTime` on, macOS slows the encoder to just
            // keep up after a few seconds, adding over 4 ms to every frame.
            kVTCompressionPropertyKey_RealTime: false,
            kVTCompressionPropertyKey_ProfileLevel: kVTProfileLevel_HEVC_Main_AutoLevel,
            kVTCompressionPropertyKey_AllowFrameReordering: false,
            kVTCompressionPropertyKey_PrioritizeEncodingSpeedOverQuality: true,
            kVTCompressionPropertyKey_ExpectedFrameRate: fps,
            kVTCompressionPropertyKey_AverageBitRate: bitrate,
            // Keyframes are large, so send them only when the tablet asks.
            kVTCompressionPropertyKey_MaxKeyFrameInterval: Int32.max,
            kVTCompressionPropertyKey_ColorPrimaries: kCMFormatDescriptionColorPrimaries_ITU_R_709_2,
            kVTCompressionPropertyKey_TransferFunction: kCMFormatDescriptionTransferFunction_ITU_R_709_2,
            kVTCompressionPropertyKey_YCbCrMatrix: kCMFormatDescriptionYCbCrMatrix_ITU_R_709_2,
        ]
        for (k, v) in properties { VTSessionSetProperty(s, key: k, value: v as CFTypeRef) }
        VTCompressionSessionPrepareToEncodeFrames(s)
    }

    /// `done` receives nil if the encoder dropped the frame.
    func encode(_ image: CVPixelBuffer, at time: CMTime, keyframe: Bool, done: @escaping (Packet?) -> Void) {
        let options = keyframe ? [kVTEncodeFrameOptionKey_ForceKeyFrame: true] as CFDictionary : nil
        let status = VTCompressionSessionEncodeFrame(
            session, imageBuffer: image, presentationTimeStamp: time, duration: .invalid,
            frameProperties: options, infoFlagsOut: nil
        ) { status, _, sample in
            guard status == noErr, let sample, let block = CMSampleBufferGetDataBuffer(sample) else { return done(nil) }
            let info = (CMSampleBufferGetSampleAttachmentsArray(sample, createIfNecessary: false) as? [[CFString: Any]])?.first
            let isKey = !(info?[kCMSampleAttachmentKey_NotSync] as? Bool ?? false)
            let sets = isKey ? Self.parameterSets(CMSampleBufferGetFormatDescription(sample)) : []
            var contiguous: CMBlockBuffer? = block
            let length = CMBlockBufferGetDataLength(block)
            if !CMBlockBufferIsRangeContiguous(block, atOffset: 0, length: length) {
                CMBlockBufferCreateContiguous(
                    allocator: nil, sourceBuffer: block, blockAllocator: nil, customBlockSource: nil,
                    offsetToData: 0, dataLength: length, flags: 0, blockBufferOut: &contiguous)
            }
            var p: UnsafeMutablePointer<CChar>?
            guard let contiguous, CMBlockBufferGetDataPointer(
                contiguous, atOffset: 0, lengthAtOffsetOut: nil, totalLengthOut: nil, dataPointerOut: &p) == noErr, let p
            else { return done(nil) }
            withExtendedLifetime(contiguous) {
                done(Packet(data: UnsafeRawBufferPointer(start: p, count: length), keyframe: isKey, parameterSets: sets))
            }
        }
        if status != noErr { done(nil) }
    }

    func setBitrate(_ bitrate: Int) {
        VTSessionSetProperty(session, key: kVTCompressionPropertyKey_AverageBitRate, value: bitrate as CFNumber)
    }

    /// Waits for frames in progress. No callback runs after this returns.
    func finish() {
        VTCompressionSessionCompleteFrames(session, untilPresentationTimeStamp: .invalid)
        VTCompressionSessionInvalidate(session)
    }

    private static func parameterSets(_ format: CMFormatDescription?) -> [UInt8] {
        guard let format else { return [] }
        var out: [UInt8] = []
        var count = 0
        CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(
            format, parameterSetIndex: 0, parameterSetPointerOut: nil, parameterSetSizeOut: nil,
            parameterSetCountOut: &count, nalUnitHeaderLengthOut: nil)
        for i in 0..<count {
            var p: UnsafePointer<UInt8>?
            var n = 0
            guard CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(
                format, parameterSetIndex: i, parameterSetPointerOut: &p, parameterSetSizeOut: &n,
                parameterSetCountOut: nil, nalUnitHeaderLengthOut: nil) == noErr, let p else { continue }
            out += [0, 0, 0, 1]
            out += UnsafeBufferPointer(start: p, count: n)
        }
        return out
    }
}
