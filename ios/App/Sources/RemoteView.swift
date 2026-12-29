import SwiftUI
import UIKit

/// How a finger drives the remote pointer.
enum TouchMode { case trackpad, direct }

/// The remote desktop surface: renders frames and turns touches into mouse input.
/// Typing goes through `typist`, a hidden text view with a Mac key bar above the soft keyboard.
final class RemoteSurface: UIView, UIGestureRecognizerDelegate {
    var session: RdpSession?
    var mode: TouchMode = .trackpad

    private let imageLayer = CALayer()
    private let cursorLayer = CAShapeLayer()
    private(set) var desktop = CGSize.zero
    private var cursor = CGPoint(x: 100, y: 100) // desktop pixels
    private var scale: CGFloat = 1                // view points per desktop pixel
    private var center_ = CGPoint.zero            // desktop pixel shown at the middle of the view
    private var laidOutWidth: CGFloat = 0
    private var dragging = false
    private var lastHold = CGPoint.zero
    private var scrollRemainder: CGFloat = 0
    private var twoFinger = TwoFinger.undecided
    private var twoFingerStart: [CGPoint] = [] // where the fingers were when the second one landed
    private let pan1 = UIPanGestureRecognizer()
    private let pan3 = UIPanGestureRecognizer()
    private var swiped = false
    private var sideways = false // this scroll goes left-right; one axis at a time keeps it straight
    private var zoomAnchor = CGPoint.zero
    private var glide: CADisplayLink?
    private var glideVelocity = CGPoint.zero
    private let typist = Typist()
    let keyBar = KeyBar()

    override init(frame: CGRect) {
        super.init(frame: frame)
        backgroundColor = .black
        clipsToBounds = true
        imageLayer.magnificationFilter = .linear
        imageLayer.actions = ["contents": NSNull(), "frame": NSNull(), "bounds": NSNull(), "position": NSNull()]
        layer.addSublayer(imageLayer)
        cursorLayer.path = Self.arrowPath()
        cursorLayer.fillColor = UIColor.white.cgColor
        cursorLayer.strokeColor = UIColor.black.cgColor
        cursorLayer.lineWidth = 1
        cursorLayer.actions = ["position": NSNull()]
        layer.addSublayer(cursorLayer)
        typist.surface = self
        keyBar.surface = self
        addSubview(typist)
        accessibilityIdentifier = "desktop"
        installGestures()
    }

    required init?(coder: NSCoder) { fatalError() }

    // MARK: Rendering

    func render() {
        guard let image = session?.currentImage() else { return }
        let size = CGSize(width: image.width, height: image.height)
        if size != desktop { desktop = size; laidOutWidth = 0; setNeedsLayout() }
        imageLayer.contents = image
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        guard desktop.width > 0, bounds.width > 0, bounds.height > 0 else { return }
        if bounds.width != laidOutWidth { // first picture or rotation; the keyboard only changes the height
            laidOutWidth = bounds.width
            scale = readableScale
            center_ = cursor
        }
        keepCursorVisible()
        refresh()
    }

    private var fitScale: CGFloat { min(bounds.width / desktop.width, bounds.height / desktop.height) }

    /// Held upright, fitting the whole desktop leaves a strip too small to read, so fill the
    /// height instead and let the view follow the pointer sideways.
    private var readableScale: CGFloat { bounds.height > bounds.width ? bounds.height / desktop.height : fitScale }

    /// Switch between the whole desktop and a readable size around the pointer.
    func toggleZoom() {
        guard desktop.width > 0 else { return }
        let whole = scale <= fitScale * 1.01
        scale = whole ? max(readableScale, fitScale * 2) : fitScale
        center_ = cursor
        refresh()
    }

    private func toDesktop(_ p: CGPoint) -> CGPoint {
        CGPoint(x: center_.x + (p.x - bounds.midX) / scale, y: center_.y + (p.y - bounds.midY) / scale)
    }

    private func toView(_ d: CGPoint) -> CGPoint {
        CGPoint(x: bounds.midX + (d.x - center_.x) * scale, y: bounds.midY + (d.y - center_.y) * scale)
    }

    /// Clamp the viewport (no gap at the edges; a desktop smaller than the view stays centred) and redraw.
    private func refresh() {
        let half = CGSize(width: bounds.width / scale / 2, height: bounds.height / scale / 2)
        func clamp(_ v: CGFloat, _ half: CGFloat, _ size: CGFloat) -> CGFloat {
            half * 2 >= size ? size / 2 : min(max(v, half), size - half)
        }
        center_ = CGPoint(x: clamp(center_.x, half.width, desktop.width), y: clamp(center_.y, half.height, desktop.height))
        imageLayer.frame = CGRect(origin: toView(.zero), size: CGSize(width: desktop.width * scale, height: desktop.height * scale))
        updateCursorLayer()
    }

    private func updateCursorLayer() {
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        cursorLayer.position = toView(cursor)
        CATransaction.commit()
    }

    private static func arrowPath() -> CGPath {
        let p = UIBezierPath()
        p.move(to: .zero)
        p.addLine(to: CGPoint(x: 0, y: 17))
        p.addLine(to: CGPoint(x: 4.5, y: 13))
        p.addLine(to: CGPoint(x: 7.5, y: 19.5))
        p.addLine(to: CGPoint(x: 10, y: 18.5))
        p.addLine(to: CGPoint(x: 7, y: 12))
        p.addLine(to: CGPoint(x: 12.5, y: 12))
        p.close()
        return p.cgPath
    }

    // MARK: Pointer

    private func moveCursor(to d: CGPoint) {
        guard desktop.width > 0 else { return }
        cursor = CGPoint(x: min(max(d.x, 0), desktop.width - 1), y: min(max(d.y, 0), desktop.height - 1))
        session?.mouseMove(Int(cursor.x), Int(cursor.y))
        keepCursorVisible()
        refresh()
    }

    /// Scroll the viewport so the pointer never leaves the screen.
    private func keepCursorVisible() {
        let v = toView(cursor)
        let mx = min(60, bounds.width / 4), my = min(60, bounds.height / 4)
        if v.x < mx { center_.x -= (mx - v.x) / scale } else if v.x > bounds.width - mx { center_.x += (v.x - bounds.width + mx) / scale }
        if v.y < my { center_.y -= (my - v.y) / scale } else if v.y > bounds.height - my { center_.y += (v.y - bounds.height + my) / scale }
    }

    /// Relative motion with acceleration: slow fingers aim precisely, quick ones cross the desktop.
    private func moveCursor(by t: CGPoint, velocity v: CGPoint) {
        let gain = (0.9 + min(hypot(v.x, v.y) / 600, 1.8)) / scale
        moveCursor(to: CGPoint(x: cursor.x + t.x * gain, y: cursor.y + t.y * gain))
    }

    private func click(_ button: UInt8) {
        UIImpactFeedbackGenerator(style: .light).impactOccurred()
        moveCursor(to: cursor) // the Mac's pointer may be elsewhere (new session, local mouse)
        session?.mouseButton(button, down: true)
        session?.mouseButton(button, down: false)
    }

    // MARK: Gestures

    private func installGestures() {
        let tap = UITapGestureRecognizer(target: self, action: #selector(onTap))
        let twoTap = UITapGestureRecognizer(target: self, action: #selector(onTwoFingerTap))
        twoTap.numberOfTouchesRequired = 2
        pan1.addTarget(self, action: #selector(onPan))
        pan1.maximumNumberOfTouches = 1
        let pan2 = UIPanGestureRecognizer(target: self, action: #selector(onScroll))
        pan2.minimumNumberOfTouches = 2
        pan2.maximumNumberOfTouches = 2
        pan2.allowedScrollTypesMask = .all // trackpad/mouse wheel on iPad too
        let pinch = UIPinchGestureRecognizer(target: self, action: #selector(onPinch))
        let hold = UILongPressGestureRecognizer(target: self, action: #selector(onHold))
        hold.minimumPressDuration = 0.35
        for g in [tap, twoTap, pan1, pan2, pinch, hold] as [UIGestureRecognizer] {
            g.delegate = self
            addGestureRecognizer(g)
        }
        // Not UISwipeGestureRecognizer: it misses swipes whose fingers land one after another, as real ones do.
        pan3.addTarget(self, action: #selector(onThreeFingerPan))
        pan3.minimumNumberOfTouches = 3
        pan3.maximumNumberOfTouches = 3
        pan3.delegate = self
        addGestureRecognizer(pan3)
    }

    // Recognizers hold back touches by default. With several fingers landing a few ms apart, UIKit crashes doing
    // that (nil insert in _delayTouchesForEvent, iOS 27). SwiftUI and the window add their own recognizers above
    // this view, so they must be switched off too, and only once we are in the window.
    override func didMoveToWindow() {
        super.didMoveToWindow()
        var v: UIView? = self
        while let cur = v {
            for g in cur.gestureRecognizers ?? [] {
                g.delaysTouchesBegan = false
                g.delaysTouchesEnded = false
            }
            v = cur.superview
        }
    }

    override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) {
        let down = (event?.allTouches ?? []).filter { $0.phase != .ended && $0.phase != .cancelled }
        if down.count == 2 { twoFingerStart = down.map { $0.location(in: self) } }
        stopGlide() // a finger down catches the scroll, as on any iOS list
        super.touchesBegan(touches, with: event)
    }

    /// The Mac trackpad's three-finger swipes, as the shortcuts behind them (⌃ + arrow). Once per touch.
    @objc private func onThreeFingerPan(_ g: UIPanGestureRecognizer) {
        if g.state == .began {
            swiped = false
            // Drop whatever the first one or two fingers had started (moving, dragging, scrolling).
            for other in gestureRecognizers ?? [] where other !== g { cancel(other) }
        }
        let t = g.translation(in: self)
        guard !swiped, max(abs(t.x), abs(t.y)) > 40 else { return }
        swiped = true
        let key = abs(t.x) > abs(t.y) ? (t.x < 0 ? Scancode.right : Scancode.left) : (t.y < 0 ? Scancode.up : Scancode.down)
        combo([Scancode.ctrl], key)
    }

    func gestureRecognizer(_ a: UIGestureRecognizer, shouldRecognizeSimultaneouslyWith b: UIGestureRecognizer) -> Bool {
        // More fingers may land after the first has started moving the pointer; the gesture with
        // more fingers then takes over (`cancel`). Pinch and scroll decide between themselves.
        a is UIPanGestureRecognizer && b is UIPanGestureRecognizer
            || a is UIPinchGestureRecognizer && b is UIPanGestureRecognizer
            || b is UIPinchGestureRecognizer && a is UIPanGestureRecognizer
    }

    private func cancel(_ g: UIGestureRecognizer) {
        g.isEnabled = false
        g.isEnabled = true
    }

    @objc private func onTap(_ g: UITapGestureRecognizer) {
        if mode == .direct { moveCursor(to: toDesktop(g.location(in: self))) }
        click(0)
    }

    @objc private func onTwoFingerTap(_ g: UITapGestureRecognizer) {
        if mode == .direct { moveCursor(to: toDesktop(g.location(in: self))) }
        click(2)
    }

    @objc private func onPan(_ g: UIPanGestureRecognizer) {
        switch mode {
        case .trackpad:
            let t = g.translation(in: self)
            g.setTranslation(.zero, in: self)
            moveCursor(by: t, velocity: g.velocity(in: self))
        case .direct:
            // Finger = pointer with the button held: select text, drag windows.
            moveCursor(to: toDesktop(g.location(in: self)))
            if g.state == .began { session?.mouseButton(0, down: true) }
            if g.state == .ended || g.state == .cancelled { session?.mouseButton(0, down: false) }
        }
    }

    /// Long-press: in trackpad mode press-and-drag (button held while moving); in direct mode a right click.
    @objc private func onHold(_ g: UILongPressGestureRecognizer) {
        if mode == .direct {
            if g.state == .began { moveCursor(to: toDesktop(g.location(in: self))); click(2) }
            return
        }
        switch g.state {
        case .began:
            UIImpactFeedbackGenerator(style: .medium).impactOccurred()
            dragging = true
            lastHold = g.location(in: self)
            moveCursor(to: cursor)
            session?.mouseButton(0, down: true)
        case .changed:
            let p = g.location(in: self)
            let gain = 1.2 / scale
            moveCursor(to: CGPoint(x: cursor.x + (p.x - lastHold.x) * gain, y: cursor.y + (p.y - lastHold.y) * gain))
            lastHold = p
        default:
            if dragging { session?.mouseButton(0, down: false) }
            dragging = false
        }
    }

    /// Fingers moving the same way scroll, moving apart or together (or one around a resting one) zoom.
    /// Not judged by distance alone: that also changes when one finger of a scroll starts late.
    private func twoFingerIntent(_ g: UIGestureRecognizer) -> TwoFinger {
        guard g.numberOfTouches == 2, twoFingerStart.count == 2 else { return .undecided }
        let now = (0..<2).map { g.location(ofTouch: $0, in: self) }
        var start = twoFingerStart
        func distance(_ p: CGPoint, _ q: CGPoint) -> CGFloat { hypot(p.x - q.x, p.y - q.y) }
        // The two lists may be in different order: pair each finger with the nearer start.
        if distance(now[0], start[1]) + distance(now[1], start[0]) < distance(now[0], start[0]) + distance(now[1], start[1]) { start.swapAt(0, 1) }
        let a = CGPoint(x: now[0].x - start[0].x, y: now[0].y - start[0].y)
        let b = CGPoint(x: now[1].x - start[1].x, y: now[1].y - start[1].y)
        let (near, far) = (min(hypot(a.x, a.y), hypot(b.x, b.y)), max(hypot(a.x, a.y), hypot(b.x, b.y)))
        if near > 6 { return a.x * b.x + a.y * b.y > 0 ? .scroll : .zoom }
        return far > 60 ? .zoom : .undecided
    }

    /// Two fingers either scroll or zoom, whichever they clearly start doing first; never both.
    @objc private func onScroll(_ g: UIPanGestureRecognizer) {
        let t = g.translation(in: self)
        if g.state == .began {
            cancel(pan1)
            scrollRemainder = 0
        }
        if twoFinger == .undecided, twoFingerIntent(g) == .scroll {
            twoFinger = .scroll
            sideways = abs(t.x) > abs(t.y) * 1.5
            if mode == .direct { moveCursor(to: toDesktop(g.location(in: self))) } // scroll what is under the fingers
        }
        if g.state == .ended, twoFinger == .scroll { startGlide(g.velocity(in: self)) }
        if twoFinger == .scroll {
            g.setTranslation(.zero, in: self)
            scroll(by: t)
            if [.ended, .cancelled, .failed].contains(g.state) { twoFinger = .undecided }
        }
    }

    /// Natural scrolling: content follows the fingers. ~3 wheel units per point feels like a Mac trackpad.
    private func scroll(by t: CGPoint) {
        scrollRemainder += (sideways ? -t.x : t.y) * 3
        let units = Int(scrollRemainder)
        scrollRemainder -= CGFloat(units)
        session?.wheel(vertical: !sideways, units: units)
    }

    private func startGlide(_ v: CGPoint) {
        stopGlide()
        guard hypot(v.x, v.y) > 200 else { return }
        glideVelocity = v
        glide = CADisplayLink(target: self, selector: #selector(onGlide))
        glide?.add(to: .main, forMode: .common)
    }

    private func stopGlide() {
        glide?.invalidate()
        glide = nil
    }

    @objc private func onGlide(_ link: CADisplayLink) {
        let dt = link.targetTimestamp - link.timestamp
        scroll(by: CGPoint(x: glideVelocity.x * dt, y: glideVelocity.y * dt))
        let decay = pow(0.05, dt) // 95 % gone after a second
        glideVelocity.x *= decay
        glideVelocity.y *= decay
        if hypot(glideVelocity.x, glideVelocity.y) < 20 || session == nil { stopGlide() }
    }

    @objc private func onPinch(_ g: UIPinchGestureRecognizer) {
        guard desktop.width > 0 else { return }
        if g.state == .began { cancel(pan1) }
        if twoFingerIntent(g) == .zoom, twoFinger == .undecided {
            twoFinger = .zoom
            g.scale = 1
            zoomAnchor = toDesktop(g.location(in: self))
        }
        if twoFinger == .zoom, g.state == .changed, g.numberOfTouches == 2 {
            scale = min(max(scale * g.scale, fitScale), max(4, fitScale))
            g.scale = 1
            // Keep the spot that was between the fingers there: zooms and moves the view at once.
            let p = g.location(in: self)
            center_ = CGPoint(x: zoomAnchor.x - (p.x - bounds.midX) / scale, y: zoomAnchor.y - (p.y - bounds.midY) / scale)
            refresh()
        }
        if twoFinger == .zoom, [.ended, .cancelled, .failed].contains(g.state) { twoFinger = .undecided }
    }

    // MARK: Keyboard

    var modifiers: Set<UInt16> = [] { didSet { keyBar.refresh() } }

    var keyboardShown: Bool { typist.isFirstResponder }
    func showKeyboard(_ show: Bool) { _ = show ? typist.becomeFirstResponder() : typist.resignFirstResponder() }

    func type(_ text: String) {
        for ch in text {
            if ch.isNewline { tapKey(Scancode.enter); continue }
            if ch == "\t" { tapKey(Scancode.tab); continue }
            if !modifiers.isEmpty, let (code, shift) = Scancode.forCharacter(ch) {
                tapKey(code, extraShift: shift)
                continue
            }
            for scalar in ch.unicodeScalars {
                session?.unicode(scalar, down: true)
                session?.unicode(scalar, down: false)
            }
        }
    }

    /// Press a key with the latched modifiers (then release them, like iOS's own shift key).
    func tapKey(_ code: UInt16, extraShift: Bool = false) {
        var mods = Array(modifiers)
        if extraShift && !modifiers.contains(Scancode.shift) { mods.append(Scancode.shift) }
        mods.forEach { session?.key($0, down: true) }
        session?.key(code, down: true)
        session?.key(code, down: false)
        mods.reversed().forEach { session?.key($0, down: false) }
        modifiers = []
    }

    func combo(_ mods: Set<UInt16>, _ key: UInt16) {
        modifiers = mods
        tapKey(key)
    }

    /// Hardware keyboards (iPad / Bluetooth): real key events pass through as scancodes.
    func forwardPresses(_ presses: Set<UIPress>, down: Bool) -> Bool {
        var handled = false
        for p in presses {
            guard let key = p.key, let code = HIDMap.scancode(key.keyCode) else { continue }
            session?.key(code, down: down)
            handled = true
        }
        return handled
    }
}

enum TwoFinger { case undecided, scroll, zoom }

/// Hidden text view that owns the keyboard. A real text view (rather than bare `UIKeyInput`)
/// is what lets Zhuyin, Pinyin, dictation and emoji compose; only finished text is sent on.
final class Typist: UITextView, UITextViewDelegate {
    weak var surface: RemoteSurface?

    init() {
        super.init(frame: CGRect(x: 0, y: 0, width: 1, height: 1), textContainer: nil)
        alpha = 0.02
        delegate = self
        accessibilityIdentifier = "typist"
        autocorrectionType = .no
        autocapitalizationType = .none
        spellCheckingType = .no
        smartQuotesType = .no
        smartDashesType = .no
        smartInsertDeleteType = .no
        inlinePredictionType = .no
    }

    required init?(coder: NSCoder) { fatalError() }

    override var inputAccessoryView: UIView? { get { surface?.keyBar } set {} }
    override var editingInteractionConfiguration: UIEditingInteractionConfiguration { .none } // three fingers are ours
    override var hasText: Bool { true } // keeps backspace (and its auto-repeat) working while empty

    func textViewDidChange(_ textView: UITextView) {
        guard markedTextRange == nil, let done = text, !done.isEmpty else { return } // still composing
        text = ""
        surface?.type(done)
    }

    override func deleteBackward() {
        if markedTextRange != nil { super.deleteBackward() } else { surface?.tapKey(Scancode.backspace) }
    }

    override func pressesBegan(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        if surface?.forwardPresses(presses, down: true) != true { super.pressesBegan(presses, with: event) }
    }

    override func pressesEnded(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        if surface?.forwardPresses(presses, down: false) != true { super.pressesEnded(presses, with: event) }
    }

    override func pressesCancelled(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        if surface?.forwardPresses(presses, down: false) != true { super.pressesCancelled(presses, with: event) }
    }
}

/// USB HID usage → set-1 scancode for hardware keyboards.
enum HIDMap {
    static func scancode(_ k: UIKeyboardHIDUsage) -> UInt16? {
        let v = k.rawValue
        if (0x04...0x1D).contains(v) { return letters[v - 0x04] }
        if (0x1E...0x27).contains(v) { return UInt16(0x02 + v - 0x1E) }
        if (0x3A...0x43).contains(v) { return UInt16(0x3B + v - 0x3A) }
        return table[v]
    }

    private static let letters: [UInt16] = [0x1E, 0x30, 0x2E, 0x20, 0x12, 0x21, 0x22, 0x23, 0x17, 0x24, 0x25, 0x26, 0x32,
                                            0x31, 0x18, 0x19, 0x10, 0x13, 0x1F, 0x14, 0x16, 0x2F, 0x11, 0x2D, 0x15, 0x2C]
    private static let table: [Int: UInt16] = [
        0x28: 0x1C, 0x29: 0x01, 0x2A: 0x0E, 0x2B: 0x0F, 0x2C: 0x39, 0x2D: 0x0C, 0x2E: 0x0D, 0x2F: 0x1A, 0x30: 0x1B,
        0x31: 0x2B, 0x33: 0x27, 0x34: 0x28, 0x35: 0x29, 0x36: 0x33, 0x37: 0x34, 0x38: 0x35, 0x39: 0x3A,
        0x44: 0x57, 0x45: 0x58, 0x4A: 0xE047, 0x4B: 0xE049, 0x4C: 0xE053, 0x4D: 0xE04F, 0x4E: 0xE051,
        0x4F: 0xE04D, 0x50: 0xE04B, 0x51: 0xE050, 0x52: 0xE048,
        0xE0: 0x1D, 0xE1: 0x2A, 0xE2: 0x38, 0xE3: 0xE05B, 0xE4: 0xE01D, 0xE5: 0x36, 0xE6: 0xE038, 0xE7: 0xE05C,
    ]
}

/// Keys the iOS keyboard lacks, above it: sticky ⌘ ⌥ ⌃ ⇧, Esc, Tab, arrows, and Mac shortcuts.
final class KeyBar: UIInputView {
    weak var surface: RemoteSurface?
    private var modifierButtons: [(UInt16, UIButton)] = []

    init() {
        super.init(frame: CGRect(x: 0, y: 0, width: 0, height: 48), inputViewStyle: .keyboard)
        allowsSelfSizing = true
        let scroll = UIScrollView()
        scroll.showsHorizontalScrollIndicator = false
        // Lives in the keyboard's window, outside RemoteView's superview chain, so it needs its own switch-off.
        scroll.delaysContentTouches = false
        scroll.panGestureRecognizer.delaysTouchesBegan = false
        scroll.panGestureRecognizer.delaysTouchesEnded = false
        let stack = UIStackView()
        stack.spacing = 6
        stack.translatesAutoresizingMaskIntoConstraints = false
        scroll.translatesAutoresizingMaskIntoConstraints = false
        scroll.addSubview(stack)
        addSubview(scroll)
        NSLayoutConstraint.activate([
            scroll.leadingAnchor.constraint(equalTo: leadingAnchor), scroll.trailingAnchor.constraint(equalTo: trailingAnchor),
            scroll.topAnchor.constraint(equalTo: topAnchor), scroll.bottomAnchor.constraint(equalTo: bottomAnchor),
            stack.leadingAnchor.constraint(equalTo: scroll.contentLayoutGuide.leadingAnchor, constant: 8),
            stack.trailingAnchor.constraint(equalTo: scroll.contentLayoutGuide.trailingAnchor, constant: -8),
            stack.centerYAnchor.constraint(equalTo: scroll.centerYAnchor),
            heightAnchor.constraint(equalToConstant: 48),
        ])
        for (title, code) in [("⌘", Scancode.win), ("⌥", Scancode.alt), ("⌃", Scancode.ctrl), ("⇧", Scancode.shift)] {
            let b = button(title) { [weak self] in self?.toggle(code) }
            modifierButtons.append((code, b))
            stack.addArrangedSubview(b)
        }
        let keys: [(String, () -> Void)] = [
            ("esc", { [weak self] in self?.surface?.tapKey(Scancode.esc) }),
            ("tab", { [weak self] in self?.surface?.tapKey(Scancode.tab) }),
            ("←", { [weak self] in self?.surface?.tapKey(Scancode.left) }),
            ("↑", { [weak self] in self?.surface?.tapKey(Scancode.up) }),
            ("↓", { [weak self] in self?.surface?.tapKey(Scancode.down) }),
            ("→", { [weak self] in self?.surface?.tapKey(Scancode.right) }),
            ("⌦", { [weak self] in self?.surface?.tapKey(Scancode.delete) }),
            ("⌘C", { [weak self] in self?.surface?.combo([Scancode.win], 0x2E) }),
            ("⌘V", { [weak self] in self?.surface?.combo([Scancode.win], 0x2F) }),
            ("⌘X", { [weak self] in self?.surface?.combo([Scancode.win], 0x2D) }),
            ("⌘A", { [weak self] in self?.surface?.combo([Scancode.win], 0x1E) }),
            ("⌘Z", { [weak self] in self?.surface?.combo([Scancode.win], 0x2C) }),
            ("⌘S", { [weak self] in self?.surface?.combo([Scancode.win], 0x1F) }),
            ("⌘W", { [weak self] in self?.surface?.combo([Scancode.win], 0x11) }),
        ]
        for (title, action) in keys { stack.addArrangedSubview(button(title, action)) }
    }

    required init?(coder: NSCoder) { fatalError() }

    private func toggle(_ code: UInt16) {
        guard let s = surface else { return }
        if s.modifiers.contains(code) { s.modifiers.remove(code) } else { s.modifiers.insert(code) }
    }

    func refresh() {
        for (code, b) in modifierButtons {
            let on = surface?.modifiers.contains(code) == true
            b.configuration?.baseBackgroundColor = on ? .tintColor : .secondarySystemFill
            b.configuration?.baseForegroundColor = on ? .white : .label
        }
    }

    private func button(_ title: String, _ action: @escaping () -> Void) -> UIButton {
        var c = UIButton.Configuration.filled()
        c.title = title
        c.baseBackgroundColor = .secondarySystemFill
        c.baseForegroundColor = .label
        c.cornerStyle = .medium
        c.contentInsets = NSDirectionalEdgeInsets(top: 6, leading: 12, bottom: 6, trailing: 12)
        let b = UIButton(configuration: c, primaryAction: UIAction { _ in
            UIDevice.current.playInputClick()
            action()
        })
        b.titleLabel?.font = .systemFont(ofSize: 17, weight: .medium)
        return b
    }
}

extension KeyBar: UIInputViewAudioFeedback {
    var enableInputClicksWhenVisible: Bool { true }
}

/// SwiftUI wrapper.
struct RemoteSurfaceView: UIViewRepresentable {
    let surface: RemoteSurface
    func makeUIView(context: Context) -> RemoteSurface { surface }
    func updateUIView(_ view: RemoteSurface, context: Context) {}
}
