import CoreGraphics
import Foundation
import MacrdpCore

/// Swift face of the Rust core (`ios/core/src/ffi.rs`). Callbacks arrive on the main queue.
final class RdpSession {
    /// The Mac's key fingerprint, now proven by a login.
    var onConnected: ((String) -> Void)?
    var onFrame: (() -> Void)?
    /// Reason, and whether the link merely broke (so reconnecting makes sense).
    var onDisconnected: ((String, Bool) -> Void)?
    /// Ended because the server's key is not `knownKey`; its fingerprint.
    var onKeyChanged: ((String) -> Void)?

    /// Text copied on the Mac.
    var onClipboard: ((String) -> Void)?
    /// What `fetch` would get now.
    var onOffer: ((Offer?) -> Void)?
    /// The image asked for, as a BMP file.
    var onImage: ((Data) -> Void)?
    var onTransfer: ((Transfer) -> Void)?

    enum Offer: Equatable { case image, files(count: Int, kilobytes: Int) }
    enum Transfer { case percent(Int), done, failed }

    var sound: Bool // read on the session thread; a piece too many or too few is harmless
    private let player: SoundPlayer

    private var handle: OpaquePointer?
    private var framePending = false // touched on main only
    private var context: CGContext?

    /// `hosts`: addresses of the one Mac, preferred first.
    init(hosts: [String], port: UInt16, user: String, password: String, width: Int, height: Int, knownKey: String?,
         sound: Bool, player: SoundPlayer) {
        self.sound = sound
        self.player = player
        // The core holds this retain until it reports DISCONNECTED.
        let ctx = Unmanaged.passRetained(self).toOpaque()
        handle = mrc_connect(hosts.joined(separator: " "), port, user, password, UInt16(width), UInt16(height), knownKey, { ctx, kind, a, b, msg in
            let me = Unmanaged<RdpSession>.fromOpaque(ctx!)
            let session = me.takeUnretainedValue()
            if kind == Int32(MRC_EVENT_AUDIO) {
                if session.sound, let msg { session.player.play(Data(bytes: msg, count: Int(a)), aac: b == 1) }
                return
            }
            if kind == Int32(MRC_EVENT_CLIPBOARD) {
                guard let msg else { return }
                let text = String(decoding: UnsafeRawBufferPointer(start: msg, count: Int(a)), as: UTF8.self)
                DispatchQueue.main.async { session.onClipboard?(text) }
                return
            }
            if kind == Int32(MRC_EVENT_IMAGE) {
                guard let msg else { return }
                let bmp = Data(bytes: msg, count: Int(a))
                DispatchQueue.main.async { session.onImage?(bmp) }
                return
            }
            let text = msg.map { String(cString: $0) } ?? ""
            DispatchQueue.main.async {
                switch Int(kind) {
                case Int(MRC_EVENT_CONNECTED): session.onConnected?(text)
                case Int(MRC_EVENT_FRAME): session.frameReady()
                case Int(MRC_EVENT_OFFER):
                    session.onOffer?(a == 0 ? nil : a == 1 ? .image : .files(count: Int(a) - 1, kilobytes: Int(b)))
                case Int(MRC_EVENT_FILES): session.onTransfer?(b == 0 ? .percent(Int(a)) : b == 1 ? .done : .failed)
                default:
                    session.close() // frees the core session if the server ended it
                    if a == 2 { session.onKeyChanged?(text) } else { session.onDisconnected?(text, a == 1) }
                    me.release()
                }
            }
        }, ctx)
    }

    /// Coalesce: render at most once per main-queue turn, however many frames arrived.
    private func frameReady() {
        guard !framePending else { return }
        framePending = true
        DispatchQueue.main.async { [self] in
            framePending = false
            onFrame?()
        }
    }

    /// Latest desktop picture, or nil before the first frame.
    func currentImage() -> CGImage? {
        guard let handle else { return nil }
        var w: UInt16 = 0, h: UInt16 = 0, seq: UInt64 = 0
        _ = mrc_copy_frame(handle, nil, 0, &w, &h, &seq) // learn the size
        guard w > 0, h > 0 else { return nil }
        if context?.width != Int(w) || context?.height != Int(h) {
            context = CGContext(data: nil, width: Int(w), height: Int(h), bitsPerComponent: 8, bytesPerRow: Int(w) * 4,
                                space: CGColorSpace(name: CGColorSpace.sRGB)!,
                                bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)
        }
        guard let context, let data = context.data,
              mrc_copy_frame(handle, data.assumingMemoryBound(to: UInt8.self), context.bytesPerRow * context.height, &w, &h, &seq)
        else { return nil }
        return context.makeImage()
    }

    func mouseMove(_ x: Int, _ y: Int) { if let handle { mrc_mouse_move(handle, UInt16(clamping: x), UInt16(clamping: y)) } }
    func mouseButton(_ button: UInt8, down: Bool) { if let handle { mrc_mouse_button(handle, button, down) } }
    func wheel(vertical: Bool, units: Int) {
        guard let handle else { return }
        var left = units
        while left != 0 { // one RDP wheel event holds at most 255 units; more would be cut off
            let part = min(max(left, -240), 240)
            mrc_wheel(handle, vertical, Int16(part))
            left -= part
        }
    }
    func key(_ scancode: UInt16, down: Bool) { if let handle { mrc_key(handle, scancode, down) } }
    func unicode(_ scalar: UnicodeScalar, down: Bool) { if let handle { mrc_unicode(handle, scalar.value, down) } }

    /// Get what the Mac offered; files go into `folder`.
    func fetch(into folder: URL) { if let handle { mrc_fetch(handle, folder.path) } }
    /// Put the files in `folder` on the Mac's clipboard. They must stay there.
    func send(filesIn folder: URL) { if let handle { mrc_send_files(handle, folder.path) } }

    func close() {
        if let handle { mrc_close(handle) }
        handle = nil
    }
}
