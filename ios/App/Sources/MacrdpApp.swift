import PhotosUI
import SwiftUI
import UniformTypeIdentifiers

@main
struct MacrdpApp: App {
    // Not a @StateObject: it owns UIKit views, and creating those while SwiftUI is evaluating
    // its first screen causes an update cycle that freezes the UI (seen on iOS 27).
    private let model = AppModel()

    var body: some Scene {
        WindowGroup { RootView(model: model) }
    }
}

final class AppModel: ObservableObject {
    enum Phase: Equatable { case list, connecting, connected, reconnecting, failed(String), keyChanged(String, Mac) }

    @Published private(set) var macs = MacStore.load() { didSet { MacStore.save(macs) } }
    @Published var phase = Phase.list
    /// The Mac being connected to, or the last one.
    private(set) var current: Mac?
    @Published var sound = UserDefaults.standard.object(forKey: "sound") as? Bool ?? true {
        didSet {
            UserDefaults.standard.set(sound, forKey: "sound")
            session?.sound = sound
            if !sound { player.stop() }
        }
    }
    @Published var mode = TouchMode.trackpad { didSet { surface.mode = mode } }
    /// An image or files copied on the Mac, for the user to fetch.
    @Published private(set) var offer: RdpSession.Offer?
    /// Percent of the files that are here, while they are coming.
    @Published private(set) var transfer: Int?
    /// Files that have arrived, for the share sheet.
    @Published var received: Received?
    /// A short message over the Mac's screen.
    @Published private(set) var notice: String?
    let surface = RemoteSurface()
    private let player = SoundPlayer()
    private var session: RdpSession?
    private var password = ""
    private var retryUntil = Date.distantPast

    init() {
        Folders.clear()
        NotificationCenter.default.addObserver(forName: UIApplication.didBecomeActiveNotification, object: nil, queue: .main) { [weak self] _ in
            self?.becameActive()
        }
    }

    /// Add a Mac, or change the one with the same id.
    func save(_ mac: Mac, password: String) {
        if let i = macs.firstIndex(where: { $0.id == mac.id }) {
            let old = macs[i]
            macs[i] = mac
            forgetPassword(of: old)
        } else {
            macs.append(mac)
        }
        Keychain.set(password, for: mac)
    }

    func remove(at offsets: IndexSet) {
        let gone = offsets.map { macs[$0] }
        macs.remove(atOffsets: offsets)
        gone.forEach(forgetPassword)
        gone.forEach(KnownMacs.forget)
    }

    private func forgetPassword(of mac: Mac) {
        if !macs.contains(where: { Keychain.account($0) == Keychain.account(mac) }) { Keychain.remove(for: mac) }
    }

    func connect(_ mac: Mac, password: String) {
        current = mac
        self.password = password
        phase = .connecting
        open(mac)
    }

    private func open(_ mac: Mac) {
        // Mirroring: ask for a MacBook-shaped picture, big enough to stay sharp when zoomed in.
        // Phone-sized: a desktop shaped like this device held sideways, 1.5 Mac pixels per iOS point
        // so text is readable without zooming (macrdp sizes its virtual display to this request).
        var w = 1920, h = 1248
        if mac.screen == .phone {
            let b = UIScreen.main.bounds
            w = min(Int(max(b.width, b.height) * 1.5) & ~1, 2560)
            h = min(Int(min(b.width, b.height) * 1.5) & ~1, 1600)
        }
        let s = RdpSession(hosts: mac.hosts, port: UInt16(mac.port) ?? 3389,
                           user: mac.user, password: password, width: w, height: h, knownKey: KnownMacs.key(for: mac),
                           sound: sound, player: player)
        s.onConnected = { [weak self] key in
            guard let self, self.session === s else { return }
            KnownMacs.set(key, for: mac)
            self.phase = .connected
        }
        s.onClipboard = { text in
            // localOnly: Universal Clipboard would send it straight back to the Mac.
            UIPasteboard.general.setItems([[UTType.utf8PlainText.identifier: text]], options: [.localOnly: true])
        }
        s.onOffer = { [weak self] offer in
            guard let self, self.session === s else { return }
            if self.offer == .image { self.transfer = nil } // an image still not here won't come any more
            self.offer = offer
        }
        s.onImage = { [weak self] bmp in
            guard let self, self.session === s else { return }
            self.transfer = nil
            DispatchQueue.global(qos: .userInitiated).async {
                let png = UIImage(data: bmp)?.pngData()
                DispatchQueue.main.async {
                    guard let png else { return self.show("The image could not be read.") }
                    UIPasteboard.general.setItems([[UTType.png.identifier: png]], options: [.localOnly: true])
                    self.show("The image is ready to paste on this device.")
                }
            }
        }
        s.onTransfer = { [weak self] t in
            guard let self, self.session === s else { return }
            if case .percent(let n) = t {
                self.transfer = n
                return
            }
            self.transfer = nil
            let files = Folders.contents(self.incoming)
            if case .done = t, !files.isEmpty { self.received = Received(files: files) } else { self.show("The Mac did not send it. Copy it again.") }
        }
        s.onFrame = { [weak self] in self?.surface.render() }
        s.onDisconnected = { [weak self] reason, linkBroke in
            guard let self, self.session === s else { return }
            self.ended()
            self.lost(reason, linkBroke)
        }
        s.onKeyChanged = { [weak self] key in
            guard let self, self.session === s else { return }
            self.ended()
            self.phase = .keyChanged(key, mac)
        }
        session = s
        surface.session = s
    }

    /// The user says the changed Mac is theirs.
    func trust(_ key: String, _ mac: Mac) {
        KnownMacs.set(key, for: mac)
        phase = .connecting
        open(mac)
    }

    private func ended() {
        offer = nil
        transfer = nil
        session?.sound = false // pieces still on their way would start the player again
        session = nil
        surface.session = nil
        player.stop()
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
            guard let self, self.phase == .reconnecting, self.session == nil, let mac = self.current else { return }
            self.open(mac)
        }
    }

    /// iOS may hold a dead connection for a while; time spent in the background must not use up the retries.
    private func becameActive() {
        if phase == .reconnecting { retryUntil = Date().addingTimeInterval(60) }
    }

    func disconnect() {
        surface.showKeyboard(false)
        phase = .list
        let old = session
        ended()
        old?.close()
        Folders.clear()
    }

    private var incoming = Folders.root

    func fetch() {
        guard offer != nil, transfer == nil, let session, let folder = Folders.new() else { return }
        incoming = folder
        transfer = 0
        session.fetch(into: folder)
    }

    /// Copies what `pick` puts into the folder it is given to the Mac's clipboard.
    func send(_ pick: @escaping (URL) async throws -> Void) {
        guard let session, let folder = Folders.new() else { return }
        show("Preparing…")
        Task { @MainActor in
            do {
                try await pick(folder)
                guard self.session === session, !Folders.contents(folder).isEmpty else { return show("Nothing to send.") }
                session.send(filesIn: folder)
                show("Ready: paste on the Mac with ⌘V.")
            } catch {
                show(error.localizedDescription)
            }
        }
    }

    private func show(_ text: String) {
        notice = text
        DispatchQueue.main.asyncAfter(deadline: .now() + 4) { [weak self] in
            if self?.notice == text { self?.notice = nil }
        }
    }
}

struct RootView: View {
    @ObservedObject var model: AppModel

    var body: some View {
        switch model.phase {
        case .connected, .reconnecting:
            RemoteScreen(model: model)
        default:
            MacList(model: model)
                .onAppear {
                    #if DEBUG
                    // Test hook: SIMCTL_CHILD_MRC_HOST / _USER / _PASSWORD connect at launch.
                    let env = ProcessInfo.processInfo.environment
                    if let host = env["MRC_HOST"], let user = env["MRC_USER"], let pw = env["MRC_PASSWORD"], model.phase == .list {
                        let mac = Mac(host: host, host2: env["MRC_HOST2"], port: env["MRC_PORT"] ?? "3389", user: user)
                        KnownMacs.forget(mac) // each test run is a first connection
                        model.connect(mac, password: pw)
                    }
                    #endif
                }
        }
    }
}

struct RemoteScreen: View {
    @ObservedObject var model: AppModel
    @State private var showHelp = false
    @State private var pickFiles = false
    @State private var pickPhotos = false
    @State private var photos: [PhotosPickerItem] = []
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
        .overlay(alignment: .top) {
            if let notice = model.notice {
                Text(notice).font(.footnote).padding(10).background(.regularMaterial, in: Capsule()).padding(.top, 8)
                    .allowsHitTesting(false)
            }
        }
        .fileImporter(isPresented: $pickFiles, allowedContentTypes: [.item], allowsMultipleSelection: true) { result in
            guard let files = try? result.get(), !files.isEmpty else { return }
            model.send { folder in try await Folders.copy(files, to: folder) }
        }
        .photosPicker(isPresented: $pickPhotos, selection: $photos, preferredItemEncoding: .current)
        .onChange(of: photos) { _, items in
            guard !items.isEmpty else { return }
            photos = []
            model.send { folder in
                for item in items {
                    if let photo = try await item.loadTransferable(type: PickedPhoto.self) { try await Folders.copy([photo.file], to: folder) }
                }
            }
        }
        .sheet(item: $model.received) { ShareSheet(files: $0.files).presentationDetents([.medium, .large]) }
        .preferredColorScheme(.dark)
        .statusBarHidden()
        .persistentSystemOverlays(.hidden)
        .defersSystemGestures(on: .bottom)
        .sheet(isPresented: $showHelp) { HelpSheet(mode: model.mode) }
    }

    /// Two thumb-reach buttons; drag them anywhere when they cover something.
    private var controlPad: some View {
        VStack(spacing: 10) {
            if let percent = model.transfer {
                Text("\(percent)%").font(.footnote.monospacedDigit()).frame(width: 44, height: 44)
            } else if let offer = model.offer {
                Button { model.fetch() } label: { padIcon("square.and.arrow.down") }
                    .accessibilityLabel(offer == .image ? "Get Copied Image" : "Get Copied Files")
                    .accessibilityIdentifier("fetch")
            }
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
                if let offer = model.offer, model.transfer == nil {
                    Section("Copied on the Mac") {
                        switch offer {
                        case .image: Button("Get Image", systemImage: "photo") { model.fetch() }
                        case .files(let count, let kb):
                            Button("Get \(count) Files (\(ByteCountFormatter.string(fromByteCount: Int64(kb) * 1000, countStyle: .file)))",
                                   systemImage: "doc") { model.fetch() }
                        }
                    }
                }
                Section("Send to the Mac") {
                    Button("Photos…", systemImage: "photo.on.rectangle") { pickPhotos = true }
                    Button("Files…", systemImage: "folder") { pickFiles = true }
                }
                Section {
                    Toggle("Sound", systemImage: "speaker.wave.2", isOn: $model.sound)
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
                Section("Clipboard") {
                    Label("Text you copy on the Mac can be pasted on this device", systemImage: "doc.on.clipboard")
                    Label("After copying an image or files on the Mac, tap the arrow button to get them", systemImage: "square.and.arrow.down")
                    Label("Send photos or files from the menu, then paste on the Mac with ⌘V", systemImage: "folder")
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
