import Security
import SwiftUI

/// One Mac in the list. Its password is in the iOS Keychain, not here.
struct Mac: Codable, Equatable, Identifiable {
    var id = UUID()
    var name = ""
    var host = ""
    var host2: String? // the same Mac from elsewhere; optional because older versions didn't store it
    var port = "3389"
    var user = ""
    var screen = Screen.mirror

    enum Screen: String, Codable { case mirror, phone }

    var title: String { name.isEmpty ? host : name }
    var hosts: [String] { [host, host2 ?? ""].map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty } }
}

enum MacStore {
    /// What the app stored when it knew only one Mac.
    private struct Old: Decodable { var host, port, user: String }

    static func load(_ defaults: UserDefaults = .standard) -> [Mac] {
        if let data = defaults.data(forKey: "macs"), let macs = try? JSONDecoder().decode([Mac].self, from: data) { return macs }
        guard let data = defaults.data(forKey: "saved"), let old = try? JSONDecoder().decode(Old.self, from: data), !old.host.isEmpty
        else { return [] }
        let screen = defaults.string(forKey: "screen").flatMap(Mac.Screen.init) ?? .mirror
        let macs = [Mac(host: old.host, port: old.port, user: old.user, screen: screen)]
        save(macs, defaults) // now, so that its id stays the same
        return macs
    }

    static func save(_ macs: [Mac], _ defaults: UserDefaults = .standard) {
        defaults.set(try? JSONEncoder().encode(macs), forKey: "macs")
    }
}

/// The key fingerprint each Mac showed at its first successful login.
enum KnownMacs {
    private static func name(_ m: Mac) -> String { "key \(m.id)" }
    /// Earlier versions of the app remembered it per address.
    private static func oldName(_ m: Mac) -> String { "key \(m.host.trimmingCharacters(in: .whitespaces).lowercased()):\(m.port)" }
    static func key(for m: Mac) -> String? {
        UserDefaults.standard.string(forKey: name(m)) ?? UserDefaults.standard.string(forKey: oldName(m))
    }
    static func set(_ key: String, for m: Mac) { UserDefaults.standard.set(key, forKey: name(m)) }
    static func forget(_ m: Mac) {
        for n in [name(m), oldName(m)] { UserDefaults.standard.removeObject(forKey: n) }
    }
}

/// Passwords live in the iOS Keychain, one per user@host.
enum Keychain {
    static func account(_ m: Mac) -> String { "\(m.user)@\(m.host):\(m.port)" }

    private static func query(_ m: Mac) -> [String: Any] {
        [kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: "macrdp-mobile",
         kSecAttrAccount as String: account(m)]
    }

    static func set(_ password: String, for m: Mac) {
        remove(for: m)
        var q = query(m)
        q[kSecValueData as String] = Data(password.utf8)
        q[kSecAttrAccessible as String] = kSecAttrAccessibleWhenUnlockedThisDeviceOnly
        SecItemAdd(q as CFDictionary, nil)
    }

    static func remove(for m: Mac) { SecItemDelete(query(m) as CFDictionary) }

    static func get(for m: Mac) -> String? {
        var q = query(m)
        q[kSecReturnData as String] = true
        var out: AnyObject?
        guard SecItemCopyMatching(q as CFDictionary, &out) == errSecSuccess, let d = out as? Data else { return nil }
        return String(data: d, encoding: .utf8)
    }
}

struct MacList: View {
    @ObservedObject var model: AppModel
    @State private var editing: Mac?

    var body: some View {
        NavigationStack {
            List {
                status
                Section {
                    ForEach(model.macs) { mac in row(mac) }
                        .onDelete { model.remove(at: $0) }
                } footer: {
                    if !model.macs.isEmpty { Text("Tap a Mac to connect.") }
                }
            }
            .overlay {
                if model.macs.isEmpty {
                    ContentUnavailableView {
                        Label("No Macs Yet", systemImage: "desktopcomputer")
                    } description: {
                        Text("Add a Mac that runs macrdp.")
                    } actions: {
                        Button("Add Mac") { editing = Mac() }.buttonStyle(.borderedProminent)
                    }
                }
            }
            .navigationTitle("macrdp")
            .toolbar { Button("Add Mac", systemImage: "plus") { editing = Mac() }.accessibilityIdentifier("add") }
        }
        .sheet(item: $editing) { MacEditor(model: model, mac: $0) }
    }

    private func row(_ mac: Mac) -> some View {
        HStack {
            Button {
                if let password = Keychain.get(for: mac) { model.connect(mac, password: password) } else { editing = mac }
            } label: {
                HStack {
                    VStack(alignment: .leading, spacing: 2) {
                        Text(mac.title).foregroundStyle(Color.primary)
                        Text("\(mac.user)@\(mac.host)").font(.footnote).foregroundStyle(Color.secondary)
                    }
                    Spacer()
                    if model.phase == .connecting, model.current?.id == mac.id { ProgressView() }
                }
                .contentShape(Rectangle())
            }
            .disabled(model.phase == .connecting)
            Button("Edit \(mac.title)", systemImage: "info.circle") { editing = mac }
                .labelStyle(.iconOnly)
        }
        .buttonStyle(.borderless) // two buttons in one row: each takes only its own taps
    }

    @ViewBuilder private var status: some View {
        switch model.phase {
        case .connecting:
            Section { Button("Cancel Connecting") { model.disconnect() } }
        case .failed(let reason):
            Section("\(model.current?.title ?? "Mac"): disconnected") { Text(reason).foregroundStyle(.red).font(.footnote) }
        case .keyChanged(let key, let mac):
            Section {
                Button("Trust It and Connect", role: .destructive) { model.trust(key, mac) }
            } header: {
                Text("This may not be your Mac")
            } footer: {
                Text("The computer at \(mac.hosts.joined(separator: " or ")) is not the one you connected to before, so your password was not sent. Trust it only if you know why it changed, for example macrdp was reinstalled from scratch or this address now belongs to another Mac of yours.")
            }
        default:
            EmptyView()
        }
    }
}

struct MacEditor: View {
    let model: AppModel
    @State var mac: Mac
    @State private var password = ""
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        NavigationStack {
            Form {
                Section {
                    TextField("Name (optional)", text: $mac.name)
                    TextField("Address (192.168.1.10 or 100.x.x.x)", text: $mac.host)
                        .keyboardType(.URL).textInputAutocapitalization(.never).autocorrectionDisabled()
                    TextField("Second address (optional)", text: Binding(get: { mac.host2 ?? "" }, set: { mac.host2 = $0 }))
                        .keyboardType(.URL).textInputAutocapitalization(.never).autocorrectionDisabled()
                    TextField("Port", text: $mac.port).keyboardType(.numberPad)
                } header: {
                    Text("Mac")
                } footer: {
                    Text("With two addresses, such as the one at home and the Tailscale one, the app uses whichever answers.")
                }
                Section("Mac account") {
                    TextField("User name", text: $mac.user)
                        .textInputAutocapitalization(.never).autocorrectionDisabled()
                    SecureField("Password", text: $password)
                }
                Section {
                    Picker("Screen", selection: $mac.screen) {
                        Text("Same as the Mac").tag(Mac.Screen.mirror)
                        Text("Sized for this device").tag(Mac.Screen.phone)
                    }
                } footer: {
                    Text("Sized for this device needs VIRTUAL_DISPLAY=1 on the Mac.")
                }
            }
            .navigationTitle(mac.title.isEmpty ? "New Mac" : mac.title)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } }
                ToolbarItem(placement: .confirmationAction) {
                    Button("Save") {
                        model.save(mac, password: password)
                        dismiss()
                    }
                    .disabled(mac.host.isEmpty || UInt16(mac.port) == nil || mac.user.isEmpty || password.isEmpty)
                }
            }
        }
        .onAppear { password = Keychain.get(for: mac) ?? "" }
    }
}
