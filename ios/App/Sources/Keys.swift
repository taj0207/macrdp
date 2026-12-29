/// PC/AT set-1 scancodes. macrdp maps Win → ⌘, Alt → ⌥, Ctrl → ⌃.
enum Scancode {
    static let esc: UInt16 = 0x01, tab: UInt16 = 0x0F, enter: UInt16 = 0x1C, backspace: UInt16 = 0x0E, space: UInt16 = 0x39
    static let ctrl: UInt16 = 0x1D, shift: UInt16 = 0x2A, alt: UInt16 = 0x38, win: UInt16 = 0xE05B
    static let up: UInt16 = 0xE048, down: UInt16 = 0xE050, left: UInt16 = 0xE04B, right: UInt16 = 0xE04D
    static let delete: UInt16 = 0xE053

    /// US-layout key for a character, used when a modifier is held (⌘C must be a key, not text).
    static func forCharacter(_ c: Character) -> (code: UInt16, shift: Bool)? {
        let s = String(c)
        if let i = plain.firstIndex(of: Character(s.lowercased())), s.count == 1 {
            return (codes[plain.distance(from: plain.startIndex, to: i)], c.isUppercase)
        }
        if let i = shifted.firstIndex(of: c) {
            return (codes[shifted.distance(from: shifted.startIndex, to: i)], true)
        }
        return nil
    }

    private static let plain = Array("1234567890-=qwertyuiop[]asdfghjkl;'`\\zxcvbnm,./ ")
    private static let shifted = Array("!@#$%^&*()_+QWERTYUIOP{}ASDFGHJKL:\"~|ZXCVBNM<>? ")
    private static let codes: [UInt16] = [
        0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0A, 0x0B, 0x0C, 0x0D,
        0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1A, 0x1B,
        0x1E, 0x1F, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28, 0x29,
        0x2B, 0x2C, 0x2D, 0x2E, 0x2F, 0x30, 0x31, 0x32, 0x33, 0x34, 0x35, 0x39,
    ]
}
