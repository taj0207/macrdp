import AVFoundation

/// Plays the Mac's sound: 44.1 kHz stereo in pieces of about 20 ms, 16-bit PCM or AAC.
/// `play` may be called from any thread; everything else happens on `queue`.
final class SoundPlayer {
    private let queue = DispatchQueue(label: "sound", qos: .userInteractive)
    private let format = AVAudioFormat(standardFormatWithSampleRate: 44_100, channels: 2)!
    private let engine = AVAudioEngine()
    private let player = AVAudioPlayerNode()
    private var attached = false
    private var nextStart = Date.distantPast
    private var queued = 0 // frames handed to the player and not played yet

    /// Silence put in front when nothing is queued, so late pieces don't leave gaps.
    private let cushion = 4_410 // 0.1 s
    /// More than this waiting (the network stalled, then caught up): drop pieces, or the sound stays late.
    private let limit = 11_025 // 0.25 s

    private lazy var aac = AacDecoder(output: format)

    func play(_ data: Data, aac isAac: Bool) {
        queue.async { [self] in
            guard running(), let sound = isAac ? aac?.decode(data) : pcm(data) else { return }
            guard sound.frameLength > 0, queued + Int(sound.frameLength) <= limit else { return }
            if queued == 0, let silence = buffer(cushion) { schedule(silence) }
            schedule(sound)
        }
    }

    private func pcm(_ data: Data) -> AVAudioPCMBuffer? {
        let frames = data.count / 4
        guard let sound = buffer(frames), let out = sound.floatChannelData else { return nil }
        data.withUnsafeBytes { raw in
            for i in 0..<frames {
                for c in 0..<2 {
                    out[c][i] = Float(Int16(littleEndian: raw.loadUnaligned(fromByteOffset: i * 4 + c * 2, as: Int16.self))) / 32_768
                }
            }
        }
        return sound
    }

    func stop() {
        queue.async { [self] in
            nextStart = .distantPast
            aac = AacDecoder(output: format) // the next connection is a new stream
            guard engine.isRunning else { return }
            player.stop()
            engine.stop()
            try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
        }
    }

    /// `frames` of silence.
    private func buffer(_ frames: Int) -> AVAudioPCMBuffer? {
        guard frames > 0, let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: AVAudioFrameCount(frames)),
              let channels = buffer.floatChannelData else { return nil }
        buffer.frameLength = AVAudioFrameCount(frames)
        for c in 0..<2 { channels[c].update(repeating: 0, count: frames) }
        return buffer
    }

    private func schedule(_ buffer: AVAudioPCMBuffer) {
        let frames = Int(buffer.frameLength)
        queued += frames
        // Also called for pieces thrown away by player.stop().
        player.scheduleBuffer(buffer, completionCallbackType: .dataConsumed) { [weak self] _ in
            self?.queue.async { self?.queued -= frames }
        }
    }

    /// Starts the engine at the first sound, and again after iOS stopped it (a phone call, headphones
    /// plugged in or out). While iOS refuses, asks once a second.
    private func running() -> Bool {
        if engine.isRunning, player.isPlaying { return true }
        guard Date() >= nextStart else { return false }
        nextStart = Date().addingTimeInterval(1)
        player.stop()
        if !attached {
            attached = true
            engine.attach(player)
            engine.connect(player, to: engine.mainMixerNode, format: format)
        }
        do {
            // Plays with the ring switch on silent, like a video app; the menu has its own switch.
            try AVAudioSession.sharedInstance().setCategory(.playback, options: .mixWithOthers)
            try AVAudioSession.sharedInstance().setActive(true)
            try engine.start()
            player.play()
            return true
        } catch {
            NSLog("sound: %@", error.localizedDescription)
            return false
        }
    }
}

/// Raw AAC-LC access units, as macrdp sends them: no headers, 1024 frames each, 44.1 kHz stereo.
final class AacDecoder {
    private let converter: AVAudioConverter
    private let output: AVAudioFormat

    init?(output: AVAudioFormat) {
        var kind = AudioStreamBasicDescription(mSampleRate: 44_100, mFormatID: kAudioFormatMPEG4AAC, mFormatFlags: 0, mBytesPerPacket: 0,
                                               mFramesPerPacket: 1024, mBytesPerFrame: 0, mChannelsPerFrame: 2, mBitsPerChannel: 0, mReserved: 0)
        guard let input = AVAudioFormat(streamDescription: &kind), let converter = AVAudioConverter(from: input, to: output) else { return nil }
        self.converter = converter
        self.output = output
    }

    func decode(_ unit: Data) -> AVAudioPCMBuffer? {
        guard !unit.isEmpty, let sound = AVAudioPCMBuffer(pcmFormat: output, frameCapacity: 2048) else { return nil }
        let packet = AVAudioCompressedBuffer(format: converter.inputFormat, packetCapacity: 1, maximumPacketSize: unit.count)
        unit.copyBytes(to: packet.data.assumingMemoryBound(to: UInt8.self), count: unit.count)
        packet.byteLength = UInt32(unit.count)
        packet.packetCount = 1
        packet.packetDescriptions?[0] = AudioStreamPacketDescription(mStartOffset: 0, mVariableFramesInPacket: 0, mDataByteSize: UInt32(unit.count))
        var given = false
        var error: NSError?
        let status = converter.convert(to: sound, error: &error) { _, status in
            status.pointee = given ? .noDataNow : .haveData
            defer { given = true }
            return given ? nil : packet
        }
        if status == .error { NSLog("AAC: %@", error?.localizedDescription ?? "?") }
        return status == .error ? nil : sound
    }
}
