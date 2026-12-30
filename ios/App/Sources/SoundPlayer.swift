import AVFoundation

/// Plays the Mac's sound: 16-bit stereo PCM at 44.1 kHz, in pieces of about 20 ms.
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

    func play(_ pcm: Data) {
        queue.async { [self] in
            guard running() else { return }
            let frames = pcm.count / 4
            guard frames > 0, queued + frames <= limit else { return }
            if queued == 0 { schedule(cushion) { _, _ in } }
            schedule(frames) { left, right in
                pcm.withUnsafeBytes { raw in
                    for i in 0..<frames {
                        left[i] = Float(Int16(littleEndian: raw.loadUnaligned(fromByteOffset: i * 4, as: Int16.self))) / 32_768
                        right[i] = Float(Int16(littleEndian: raw.loadUnaligned(fromByteOffset: i * 4 + 2, as: Int16.self))) / 32_768
                    }
                }
            }
        }
    }

    func stop() {
        queue.async { [self] in
            nextStart = .distantPast
            guard engine.isRunning else { return }
            player.stop()
            engine.stop()
            try? AVAudioSession.sharedInstance().setActive(false, options: .notifyOthersOnDeactivation)
        }
    }

    private func schedule(_ frames: Int, _ fill: (UnsafeMutablePointer<Float>, UnsafeMutablePointer<Float>) -> Void) {
        guard let buffer = AVAudioPCMBuffer(pcmFormat: format, frameCapacity: AVAudioFrameCount(frames)),
              let channels = buffer.floatChannelData else { return }
        buffer.frameLength = AVAudioFrameCount(frames)
        for c in 0..<2 { channels[c].update(repeating: 0, count: frames) }
        fill(channels[0], channels[1])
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
