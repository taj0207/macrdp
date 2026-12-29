import Security
import SwiftUI

@main
struct MacrdpApp: App {
    // Not a @StateObject: it owns UIKit views, and creating those while SwiftUI is evaluating
    // its first screen causes an update cycle that freezes the UI (seen on iOS 27).
    private let model = AppModel()

    var body: some Scene {
        WindowGroup { RootView(model: model) }
    }
}

struct Saved: Codable, Equatable {
    var host = ""
    var port = "3389"
    var user = ""
}

final class AppModel: ObservableObject {
    enum Phase: Equatable { case form, connecting, connected, reconnecting, failed(String), keyChanged(String, Saved) }
    enum Screen: String { case mirror, phone }

    @Published var saved: Saved
    @Published var phase = Phase.form
    @Published var mode = TouchMode.trackpad { didSet { surface.mode = mode } }
    let surface = RemoteSurface()
    private var session: RdpSession?
    private var password = ""
    private var retryUntil = Date.distantPast

    init() {
        let data = UserDefaults.standard.data(forKey: "saved")
        saved = data.flatMap { try? JSONDecoder().decode(Saved.self, from: $0) } ?? Saved()
        NotificationCenter.default.addObserver(forName: UIApplication.didBecomeActiveNotification, object: nil, queue: .main) { [weak self] _ in
            self?.becameActive()
        }
    }

    func connect(password: String) {
        UserDefaults.standard.set(try? JSONEncoder().encode(saved), forKey: "saved")
        Keychain.set(password, for: saved)
        self.password = password
        phase = .connecting
        open()
    }

    private func open() {
        // Mirroring: ask for a MacBook-shaped picture, big enough to stay sharp when zoomed in.
        // Phone-sized: a desktop shaped like this device held sideways, 1.5 Mac pixels per iOS point
        // so text is readable without zooming (macrdp sizes its virtual display to this request).
        var w = 1920, h = 1248
        if UserDefaults.standard.string(forKey: "screen") == Screen.phone.rawValue {
            let b = UIScreen.main.bounds
            w = min(Int(max(b.width, b.height) * 1.5) & ~1, 2560)
            h = min(Int(min(b.width, b.height) * 1.5) & ~1, 1600)
        }
        let mac = saved // the form stays editable while connecting
        let s = RdpSession(host: saved.host.trimmingCharacters(in: .whitespaces), port: UInt16(saved.port) ?? 3389,
                           user: saved.user, password: password, width: w, height: h, knownKey: KnownMacs.key(for: mac))
        s.onConnected = { [weak self] key in
            guard let self, self.session === s else { return }
            KnownMacs.set(key, for: mac)
            self.phase = .connected
        }
        s.onFrame = { [weak self] in self?.surface.render() }
        s.onDisconnected = { [weak self] reason, linkBroke in
            guard let self, self.session === s else { return }
            self.session = nil
            self.surface.session = nil
            self.lost(reason, linkBroke)
        }
        s.onKeyChanged = { [weak self] key in
            guard let self, self.session === s else { return }
            self.session = nil
            self.surface.session = nil
            self.phase = .keyChanged(key, mac)
        }
        session = s
        surface.session = s
    }

    /// The user says the changed Mac is theirs.
    func trust(_ key: String, _ mac: Saved) {
        KnownMacs.set(key, for: mac)
        saved = mac
        phase = .connecting
        open()
    }

    /// The Mac's screen was up and the link broke (app was in the background, Wi-Fi changed, the Mac
    /// went from its login window to the desktop): keep trying for a minute. Anything else is final.
    private func lost(_ reason: String, _ linkBroke: Bool) {
        if phase == .connected { retryUntil = Date().addingTimeInterval(60) }
        guard linkBroke, phase == .connected || phase == .reconnecting, Date() < retryUntil else {
            phase = .failed(reason)
            return
        }
        phase = .reconnecting
        DispatchQueue.main.asyncAfter(deadline: .now() + 1) { [weak self] in
            guard let self, self.phase == .reconnecting, self.session == nil else { return }
            self.open()
        }
    }

    /// iOS may hold a dead connection for a while; time spent in the background must not use up the retries.
    private func becameActive() {
        if phase == .reconnecting { retryUntil = Date().addingTimeInterval(60) }
    }

    func disconnect() {
        surface.showKeyboard(false)
        phase = .form
        let old = session
        session = nil
        surface.session = nil
        old?.close()
    }
}

struct RootView: View {
    @ObservedObject var model: AppModel

    var body: some View {
        switch model.phase {
        case .connected, .reconnecting:
            RemoteScreen(model: model)
        default:
            ConnectForm(model: model)
        }
    }
}

struct ConnectForm: View {
    @ObservedObject var model: AppModel
    @State private var password = ""
    @AppStorage("screen") private var screen = AppModel.Screen.mirror

    var body: some View {
        NavigationStack {
            Form {
                Section("Mac") {
                    TextField("Address (192.168.1.10 or 100.x.x.x)", text: $model.saved.host)
                        .keyboardType(.URL).textInputAutocapitalization(.never).autocorrectionDisabled()
                    TextField("Port", text: $model.saved.port).keyboardType(.numberPad)
                }
                Section("Mac account") {
                    TextField("User name", text: $model.saved.user)
                        .textInputAutocapitalization(.never).autocorrectionDisabled()
                    SecureField("Password", text: $password)
                }
                Section {
                    Picker("Screen", selection: $screen) {
                        Text("Same as the Mac").tag(AppModel.Screen.mirror)
                        Text("Sized for this device").tag(AppModel.Screen.phone)
                    }
                } footer: {
                    Text("Sized for this device needs VIRTUAL_DISPLAY=1 on the Mac.")
                }
                Section {
                    Button {
                        model.connect(password: password)
                    } label: {
                        HStack {
                            Text(model.phase == .connecting ? "Connecting…" : "Connect")
                            if model.phase == .connecting { Spacer(); ProgressView() }
                        }
                    }
                    .disabled(model.saved.host.isEmpty || model.saved.user.isEmpty || password.isEmpty || model.phase == .connecting)
                }
                if case .failed(let reason) = model.phase {
                    Section("Disconnected") { Text(reason).foregroundStyle(.red).font(.footnote) }
                }
                if case .keyChanged(let key, let mac) = model.phase {
                    Section {
                        Button("Trust It and Connect", role: .destructive) { model.trust(key, mac) }
                    } header: {
                        Text("This may not be your Mac")
                    } footer: {
                        Text("The computer at \(mac.host) is not the one you connected to before, so your password was not sent. Trust it only if you know why it changed, for example macrdp was reinstalled from scratch or this address now belongs to another Mac of yours.")
                    }
                }
            }
            .navigationTitle("macrdp")
        }
        .onAppear {
            password = Keychain.get(for: model.saved) ?? ""
            #if DEBUG
            // Test hook: SIMCTL_CHILD_MRC_HOST / _USER / _PASSWORD connect at launch.
            let env = ProcessInfo.processInfo.environment
            if let host = env["MRC_HOST"], let user = env["MRC_USER"], let pw = env["MRC_PASSWORD"], model.phase == .form {
                model.saved = Saved(host: host, port: env["MRC_PORT"] ?? "3389", user: user)
                KnownMacs.set(nil, for: model.saved) // each test run is a first connection
                model.connect(password: pw)
            }
            #endif
        }
    }
}

struct RemoteScreen: View {
    @ObservedObject var model: AppModel
    @State private var showHelp = false
    @State private var padOffset = CGSize.zero
    @GestureState private var padDrag = CGSize.zero

    var body: some View {
        ZStack {
            Color.black.ignoresSafeArea()
            RemoteSurfaceView(surface: model.surface)
                .ignoresSafeArea(.container, edges: .bottom) // top and sides stay clear of the camera cut-out
            if model.phase == .reconnecting {
                Color.black.opacity(0.5).ignoresSafeArea()
                VStack(spacing: 14) {
                    ProgressView()
                    Text("Reconnecting…")
                    Button("Cancel") { model.disconnect() }.buttonStyle(.bordered)
                }
                .padding(24)
                .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 16))
            }
        }
        .overlay(alignment: .bottomTrailing) { if model.phase == .connected { controlPad } }
        .preferredColorScheme(.dark)
        .statusBarHidden()
        .persistentSystemOverlays(.hidden)
        .defersSystemGestures(on: .bottom)
        .sheet(isPresented: $showHelp) { HelpSheet(mode: model.mode) }
    }

    /// Two thumb-reach buttons; drag them anywhere when they cover something.
    private var controlPad: some View {
        VStack(spacing: 10) {
            Button { model.surface.showKeyboard(!model.surface.keyboardShown) } label: { padIcon("keyboard") }
                .accessibilityIdentifier("keyboard")
            Menu {
                Section("Mac") {
                    Button("Mission Control", systemImage: "rectangle.3.group") { model.surface.combo([Scancode.ctrl], Scancode.up) }
                    Button("Previous App", systemImage: "arrow.left.arrow.right") { model.surface.combo([Scancode.win], Scancode.tab) }
                    Button("Spotlight", systemImage: "magnifyingglass") { model.surface.combo([Scancode.win], Scancode.space) }
                    Button("Type Phone Clipboard", systemImage: "doc.on.clipboard") {
                        if let text = UIPasteboard.general.string { model.surface.type(text) }
                    }
                }
                Section {
                    Button("Zoom In / Out", systemImage: "plus.magnifyingglass") { model.surface.toggleZoom() }
                    Picker("Touch", selection: $model.mode) {
                        Label("Trackpad", systemImage: "rectangle.and.hand.point.up.left").tag(TouchMode.trackpad)
                        Label("Direct Touch", systemImage: "hand.tap").tag(TouchMode.direct)
                    }
                    Button("Gestures", systemImage: "questionmark.circle") { showHelp = true }
                }
                Button("Disconnect", systemImage: "xmark", role: .destructive) { model.disconnect() }
            } label: { padIcon("ellipsis") }
                .accessibilityIdentifier("menu")
        }
        .padding(6)
        .background(.ultraThinMaterial, in: Capsule())
        .foregroundStyle(.primary)
        .opacity(0.85)
        .offset(x: padOffset.width + padDrag.width, y: padOffset.height + padDrag.height)
        .simultaneousGesture(DragGesture(minimumDistance: 12)
            .updating($padDrag) { v, state, _ in state = v.translation }
            .onEnded { v in
                let b = UIScreen.main.bounds // stay reachable
                padOffset.width = min(0, max(padOffset.width + v.translation.width, 90 - b.width))
                padOffset.height = min(0, max(padOffset.height + v.translation.height, 200 - b.height))
            })
        .padding(.trailing, 8)
        .padding(.bottom, 24)
    }

    private func padIcon(_ name: String) -> some View {
        Image(systemName: name).font(.system(size: 18, weight: .semibold)).frame(width: 44, height: 44).contentShape(Rectangle())
    }
}

struct HelpSheet: View {
    let mode: TouchMode
    var body: some View {
        NavigationStack {
            List {
                Section(mode == .trackpad ? "Trackpad mode" : "Touch mode") {
                    if mode == .trackpad {
                        Label("Slide one finger to move the pointer", systemImage: "hand.point.up.left")
                        Label("Tap to click, tap twice to double-click", systemImage: "hand.tap")
                        Label("Touch and hold, then slide, to drag", systemImage: "hand.draw")
                    } else {
                        Label("Tap where you want to click", systemImage: "hand.tap")
                        Label("Slide one finger to drag or select", systemImage: "hand.draw")
                        Label("Touch and hold to right-click", systemImage: "contextualmenu.and.cursorarrow")
                    }
                    Label("Two-finger tap: right-click", systemImage: "hand.tap")
                    Label("Two-finger slide: scroll", systemImage: "arrow.up.and.down")
                    Label("Pinch: zoom in on the Mac", systemImage: "arrow.up.left.and.arrow.down.right")
                    Label("Three fingers up: Mission Control", systemImage: "rectangle.3.group")
                    Label("Three fingers left or right: switch space", systemImage: "arrow.left.and.right")
                }
                Section("Keyboard") {
                    Label("⌘ ⌥ ⌃ ⇧ stay on for the next key", systemImage: "command")
                }
            }
            .navigationTitle("Gestures")
        }
        .presentationDetents([.medium])
    }
}

/// The key fingerprint each address showed at its first successful login.
enum KnownMacs {
    private static func name(_ s: Saved) -> String { "key \(s.host.trimmingCharacters(in: .whitespaces).lowercased()):\(s.port)" }
    static func key(for s: Saved) -> String? { UserDefaults.standard.string(forKey: name(s)) }
    static func set(_ key: String?, for s: Saved) { UserDefaults.standard.set(key, forKey: name(s)) }
}

/// Passwords live in the iOS Keychain, one per user@host.
enum Keychain {
    private static func query(_ s: Saved) -> [String: Any] {
        [kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: "macrdp-mobile",
         kSecAttrAccount as String: "\(s.user)@\(s.host):\(s.port)"]
    }

    static func set(_ password: String, for s: Saved) {
        SecItemDelete(query(s) as CFDictionary)
        var q = query(s)
        q[kSecValueData as String] = Data(password.utf8)
        q[kSecAttrAccessible as String] = kSecAttrAccessibleWhenUnlockedThisDeviceOnly
        SecItemAdd(q as CFDictionary, nil)
    }

    static func get(for s: Saved) -> String? {
        var q = query(s)
        q[kSecReturnData as String] = true
        var out: AnyObject?
        guard SecItemCopyMatching(q as CFDictionary, &out) == errSecSuccess, let d = out as? Data else { return nil }
        return String(data: d, encoding: .utf8)
    }
}
