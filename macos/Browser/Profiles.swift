import WebKit

struct Profile: Codable, Equatable {
    let id: UUID
    var name: String

    var builtIn: Bool { name == "Default" }

    init(_ name: String) {
        id = UUID()
        self.name = name
    }
}

enum Appearance: String, CaseIterable, Codable {
    case system = "System"
    case light = "Light"
    case dark = "Dark"

    var style: NSAppearance? {
        switch self {
        case .system: return nil
        case .light: return NSAppearance(named: .aqua)
        case .dark: return NSAppearance(named: .darkAqua)
        }
    }
}

enum Viewport: String, Codable, CaseIterable {
    case fill = "Fill window"
    case phone = "Phone"
    case tablet = "Tablet"
    case custom = "Custom"

    func size(in settings: Settings) -> CGSize? {
        let size: CGSize
        switch self {
        case .fill: return nil
        case .phone: size = CGSize(width: 390, height: 844)
        case .tablet: size = CGSize(width: 768, height: 1024)
        case .custom: size = CGSize(width: settings.width, height: settings.height)
        }
        return settings.rotated ? CGSize(width: size.height, height: size.width) : size
    }
}

struct Settings: Codable {
    static let maxUserProfiles = 24
    var profiles = [Profile("Default")]
    var search: Search = .duckDuckGo
    var customSearch: String?
    var appearance: Appearance = .system
    var viewport: Viewport = .fill
    var rotated = false
    var width = 1280
    var height = 800
    var zoom = 100
    var recording: RecordingOptions?

    var valid: Bool {
        (1...Self.maxUserProfiles + 1).contains(profiles.count) && (50...250).contains(zoom) &&
            [5, 10, 15].contains(recording?.fps ?? 10) &&
            (240...4096).contains(width) && (240...4096).contains(height) &&
            profiles.contains(where: \.builtIn) && Set(profiles.map(\.id)).count == profiles.count &&
            Set(profiles.map { $0.name.lowercased() }).count == profiles.count &&
            profiles.allSatisfy {
                (1...60).contains($0.name.count) && $0.name.rangeOfCharacter(from: .controlCharacters) == nil &&
                    $0.id.uuidString != "00000000-0000-0000-0000-000000000000"
            }
    }
}

@MainActor
final class Profiles {
    private let file: URL?
    private var stores: [UUID: WKWebsiteDataStore] = [:]
    private(set) var removing: UUID?
    private(set) var settings = Settings()
    private(set) var persistenceError = false

    init(directory: URL?) {
        file = directory?.appendingPathComponent("profiles.json")
        guard let file, let directory else { return }
        do {
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true,
                                                     attributes: [.posixPermissions: 0o700])
            if FileManager.default.fileExists(atPath: file.path) {
                let stream = try FileHandle(forReadingFrom: file)
                defer { try? stream.close() }
                let data = try stream.read(upToCount: 65537) ?? Data()
                guard data.count <= 65536 else { throw CocoaError(.fileReadTooLarge) }
                let loaded = try JSONDecoder().decode(Settings.self, from: data)
                guard loaded.valid else { throw CocoaError(.fileReadCorruptFile) }
                settings = loaded
            } else {
                try save()
            }
        } catch {
            persistenceError = true
        }
    }

    private func save() throws {
        guard let file else { return }
        try JSONEncoder().encode(settings).write(to: file, options: [.atomic])
    }

    func configure(_ edit: (inout Settings) -> Void) {
        var next = settings
        edit(&next)
        guard next.valid else { return }
        settings = next
        guard !persistenceError else { return }
        do { try save() } catch { persistenceError = true }
    }

    var canAdd: Bool {
        if #available(macOS 14.0, *) { return settings.profiles.count <= Settings.maxUserProfiles }
        return false
    }

    func profile(_ id: UUID) -> Profile? {
        settings.profiles.first { $0.id == id }
    }

    var defaultProfile: Profile {
        let first = settings.profiles[0]
        if first.id == removing, let fallback = settings.profiles.first(where: \.builtIn) { return fallback }
        return first
    }

    func saveProfile(_ current: Profile?, name: String) -> Profile? {
        let name = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard (1...48).contains(name.utf16.count), name.rangeOfCharacter(from: .controlCharacters) == nil,
              !settings.profiles.contains(where: { $0.id != current?.id && $0.name.lowercased() == name.lowercased() })
        else { return nil }
        if var current {
            guard !current.builtIn, current.id != removing,
                  let index = settings.profiles.firstIndex(of: current) else { return nil }
            current.name = name
            configure { $0.profiles[index] = current }
            return current
        }
        guard canAdd else { return nil }
        let profile = Profile(name)
        configure { $0.profiles.append(profile) }
        return profile
    }

    func makeDefault(_ profile: Profile) {
        guard profile.id != removing, let index = settings.profiles.firstIndex(of: profile) else { return }
        configure { $0.profiles.swapAt(0, index) }
    }

    @available(macOS 14.0, *)
    func remove(_ profile: Profile, complete: @escaping (Bool) -> Void) {
        guard !persistenceError, removing == nil, !profile.builtIn, settings.profiles.count > 1,
              settings.profiles.contains(profile) else { complete(false); return }
        removing = profile.id
        stores.removeValue(forKey: profile.id)
        let finish: @MainActor @Sendable (Error?) -> Void = { [weak self] error in
            guard let self else { return }
            self.removing = nil
            if error == nil {
                self.configure { settings in
                    if settings.profiles.first == profile,
                       let fallback = settings.profiles.firstIndex(where: \.builtIn) {
                        settings.profiles.swapAt(0, fallback)
                    }
                    settings.profiles.removeAll { $0 == profile }
                }
            }
            complete(error == nil && !self.persistenceError)
        }
        if file == nil { finish(nil) }
        else { WKWebsiteDataStore.remove(forIdentifier: profile.id, completionHandler: finish) }
    }

    func store(for profile: Profile?) -> WKWebsiteDataStore {
        guard let profile, profile.id != removing, self.profile(profile.id) != nil else { return .nonPersistent() }
        if let store = stores[profile.id] { return store }
        let store: WKWebsiteDataStore
        if file == nil || persistenceError {
            store = .nonPersistent()
        } else if #available(macOS 14.0, *) {
            store = WKWebsiteDataStore(forIdentifier: profile.id)
        } else {
            // Older systems keep one persistent store under this helper's bundle ID.
            store = profile.builtIn ? .default() : .nonPersistent()
        }
        stores[profile.id] = store
        return store
    }

    enum SiteData {
        case site(String)
        case all
    }

    private func available(_ profile: Profile) -> Bool {
        profile.id != removing && self.profile(profile.id) == profile
    }

    func sites(in profile: Profile) async -> [String] {
        guard available(profile) else { return [] }
        let records = await store(for: profile).dataRecords(ofTypes: WKWebsiteDataStore.allWebsiteDataTypes())
        guard available(profile) else { return [] }
        return Set(records.map(\.displayName)).sorted()
    }

    func clear(_ selection: SiteData, in profile: Profile) async -> Bool {
        guard available(profile) else { return false }
        let store = store(for: profile)
        let types = WKWebsiteDataStore.allWebsiteDataTypes()
        switch selection {
        case .all:
            await store.removeData(ofTypes: types, modifiedSince: .distantPast)
        case .site(let name):
            let records = await store.dataRecords(ofTypes: types).filter { $0.displayName == name }
            guard !records.isEmpty, available(profile) else { return false }
            await store.removeData(ofTypes: types, for: records)
        }
        return true
    }
}
