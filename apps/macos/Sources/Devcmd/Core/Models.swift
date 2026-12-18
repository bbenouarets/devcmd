import Foundation

// JSON of `devcmd app <query>`.

struct AppState: Decodable {
    var device: ThisDevice
    var peers: [Peer]
    var shares: [Share]
    var clipboardSync: Bool
    var dockerConnected: [String]
    var clean: CleanSettings
    var vaults: [Vault]
    var mirrors: [Mirror]
    var schedules: [Schedule]
    var revoked: [Revoked]
    var handoffs: [Handoff]

    func share(_ kind: String) -> Share? { shares.first { $0.kind == kind } }
}

struct ThisDevice: Decodable {
    var name: String
    var id: String?
    var slug: String
    var version: String
    var platform: String
    var tools: [String]
    var fingerprint: String
    var shortFingerprint: String
    var port: Int
    var serviceInstalled: Bool
    var serviceRunning: Bool?
}

struct Peer: Decodable, Identifiable, Hashable {
    var id: String
    var name: String
    var slug: String
    var addr: String
    var mac: String?
    var extra: [String]?
    var encrypted: Bool
    var shortFingerprint: String
}

struct Share: Decodable, Identifiable {
    var kind: String
    var on: Bool
    var devices: [DeviceRef]
    var projects: [String]
    var id: String { kind }
}

struct DeviceRef: Decodable, Hashable {
    var id: String
    var name: String
}

struct CleanSettings: Decodable {
    var auto: Bool
    var paths: [String]
    var olderThanDays: Int
    var caches: Bool?
    var warnFreeGb: Int?
}

struct Vault: Decodable, Identifiable {
    var name: String
    var path: String
    var remote: String
    var lastSync: Int?
    var lastError: String?
    var conflicts: [Conflict]
    var id: String { name }
}

struct Conflict: Decodable, Identifiable {
    var id: String
    var path: String
    var reason: String
    var created: Int
    var currentDevice: String
    var otherDevice: String
}

struct Mirror: Decodable, Identifiable {
    var device: String
    var deviceName: String
    var repo: String?
    var id: String { device + "/" + (repo ?? "*") }
}

struct Schedule: Decodable, Identifiable {
    var name: String
    var args: [String]
    var dir: String
    var every: Int
    var at: String?
    var lastRun: Int?
    var lastCode: Int?
    var lastSecs: Int?
    var id: String { name }

    var everyText: String {
        switch every {
        case let s where s % 604_800 == 0: return "\(s / 604_800)w"
        case let s where s % 86_400 == 0: return "\(s / 86_400)d"
        case let s where s % 3600 == 0: return "\(s / 3600)h"
        default: return "\(every / 60)m"
        }
    }
}

struct Revoked: Decodable, Identifiable {
    var id: String
    var name: String
    var at: Int
    var pending: [String]
}

struct Handoff: Decodable, Identifiable {
    var repo: String
    var branch: String?
    var from: String
    var fromName: String
    var time: Int
    var files: Int
    var id: String { repo + from }
    var shortRepo: String {
        repo.replacingOccurrences(of: "handoff/", with: "").replacingOccurrences(of: ".git", with: "")
    }
}

struct Stats: Decodable, Hashable {
    var load: Double
    /// Utilisation 0–1; older devcmd only reports the load average.
    var cpu: Double?
    var cpus: Int
    var memTotal: Int64
    var memAvailable: Int64
    var diskTotal: Int64
    var diskFree: Int64
    var uptime: Int64
    var battery: Int?
    var onBattery: Bool
    var jobs: Int
    var throttled: Bool?

    var cpuShare: Double { cpu ?? (cpus == 0 ? 0 : min(1, load / Double(cpus))) }
    var memUsed: Int64 { max(0, memTotal - memAvailable) }
    var memShare: Double { memTotal == 0 ? 0 : Double(memUsed) / Double(memTotal) }
    var diskShare: Double { diskTotal == 0 ? 0 : 1 - Double(diskFree) / Double(diskTotal) }
}

/// One entry of `devcmd app overview` (the dashboard).
struct Overview: Decodable, Identifiable {
    var name: String
    var version: String
    var platform: String
    var stats: Stats?
    var containers: [Pair<String, String>]?
    var devServers: [Pair<Int, String>]?
    var vaults: [VaultSummary]
    var acceptsBuilds: Bool
    var history: [Sample]?
    var warnings: [HealthWarning]?
    var slug: String?
    var error: String?
    var online: Bool
    var id: String { slug ?? "local" }
    var isLocal: Bool { slug == nil }
}

/// One minute of a device's load history.
struct Sample: Decodable, Hashable, Identifiable {
    var t: Int
    var cpu: Double
    var mem: Double
    var diskFree: Int64
    var id: Int { t }
    var date: Date { Date(timeIntervalSince1970: TimeInterval(t)) }
}

/// Low disk space, sustained full load, throttling, service not running.
struct HealthWarning: Decodable, Hashable, Identifiable {
    var kind: String
    var message: String
    var hint: String
    var id: String { kind }
    var symbol: String {
        switch kind {
        case "disk": return "internaldrive"
        case "cpu": return "cpu"
        case "thermal": return "thermometer.high"
        case "service": return "bolt.horizontal.circle"
        default: return "exclamationmark.triangle"
        }
    }
}

/// `devcmd app top [device]`.
struct TopList: Decodable {
    var device: String
    var cpus: Int
    var stats: Stats?
    var processes: [Proc]
}

struct Proc: Decodable, Identifiable, Hashable {
    var pid: Int
    var cpu: Double
    var mem: Double
    var rss: Int64
    var user: String
    var command: String
    var id: Int { pid }
    var name: String { (command as NSString).lastPathComponent }
}

/// `devcmd app update`.
struct UpdateStatus: Decodable {
    var current: String
    var latest: String?
    var available: Bool
    var homebrew: Bool
    var app: String?
    var appVersion: String?
}

/// A JSON array `[a, b]`.
struct Pair<A: Decodable & Hashable, B: Decodable & Hashable>: Decodable, Hashable {
    var a: A
    var b: B
    init(from decoder: Decoder) throws {
        var c = try decoder.unkeyedContainer()
        a = try c.decode(A.self)
        b = try c.decode(B.self)
    }
}

/// `[name, lastSync, error, conflicts]`
struct VaultSummary: Decodable, Hashable {
    var name: String
    var lastSync: Int?
    var error: String?
    var conflicts: Int
    init(from decoder: Decoder) throws {
        var c = try decoder.unkeyedContainer()
        name = try c.decode(String.self)
        lastSync = try c.decodeIfPresent(Int.self)
        error = try c.decodeIfPresent(String.self)
        conflicts = try c.decode(Int.self)
    }
}

struct ContainerList: Decodable {
    var containers: [Container]
    var errors: [String]
}

struct Container: Decodable, Identifiable, Hashable {
    var device: String
    var host: String?
    var id: String
    var name: String
    var image: String
    var state: String
    var status: String
    var ports: String
    var project: String
    var composeFiles: String
    var composeDir: String
    var running: Bool

    /// devcmd's name for the device (`linux:db`), from "<name> (this device)".
    var isLocal: Bool { host == nil }
}

struct PortList: Decodable {
    var ports: [Listener]
    var errors: [String]
}

struct Listener: Decodable, Identifiable, Hashable {
    var device: String
    var slug: String?
    var port: Int
    var localOnly: Bool
    var pid: Int?
    var process: String
    var kind: String
    var dir: String?
    var container: String?
    var dev: Bool
    var what: String
    var id: String { "\(slug ?? "local"):\(port)" }
}

struct LogSources: Decodable {
    var sources: [LogSource]
    var error: String?
}

struct LogSource: Decodable, Identifiable, Hashable {
    var label: String
    var id: String
}

struct Repo: Decodable, Identifiable, Hashable {
    var name: String
    var head: String?
    var lastCommit: String?
    var lastActivity: Int?
    var id: String { name }
    var shortName: String { name.hasSuffix(".git") ? String(name.dropLast(4)) : name }
}

/// `devcmd app space`: what fills the disk.
struct SpaceReport: Decodable {
    var device: String
    var diskTotal: Int64
    var diskFree: Int64
    var home: Int64
    var items: [SpaceItem]
    var folders: [SpaceFolder]
    var skipped: [String]
}

struct SpaceItem: Decodable, Identifiable, Hashable {
    var key: String
    var name: String
    var group: String
    var size: Int64
    var safe: Bool
    var note: String
    var paths: [String]
    var action: SpaceAction
    var id: String { key }
    var deletable: Bool { action.kind != "none" }
}

struct SpaceAction: Decodable, Hashable {
    var kind: String
    var args: [String]?
}

struct SpaceFolder: Decodable, Identifiable, Hashable {
    var path: String
    var size: Int64
    var id: String { path }
}

struct CleanScan: Decodable {
    var roots: [String]
    var entries: [CleanEntry]
}

struct CleanEntry: Decodable, Identifiable, Hashable {
    var label: String
    var kind: String
    var size: Int64
    var age: Int?
    var path: String?
    var command: [String]?
    var id: String { (path ?? "") + label }
}

struct ProjectInfo: Decodable {
    var path: String
    var lang: String?
    var branch: String?
    var gitRoot: String?
    var devcontainer: Bool
    var compose: Bool
}

// MARK: - Formatting

func humanBytes(_ b: Int64) -> String {
    let units = ["B", "KB", "MB", "GB", "TB"]
    var v = Double(b)
    var i = 0
    while v >= 1024 && i < units.count - 1 { v /= 1024; i += 1 }
    return v >= 100 || i == 0 ? "\(Int(v.rounded())) \(units[i])" : String(format: "%.1f %@", v, units[i])
}

func relativeTime(_ unix: Int?) -> String {
    guard let unix, unix > 0 else { return "never" }
    let f = RelativeDateTimeFormatter()
    f.unitsStyle = .short
    return f.localizedString(for: Date(timeIntervalSince1970: TimeInterval(unix)), relativeTo: Date())
}

func uptimeText(_ secs: Int64) -> String {
    let d = secs / 86_400, h = secs % 86_400 / 3600, m = secs % 3600 / 60
    if d > 0 { return "\(d)d \(h)h" }
    if h > 0 { return "\(h)h \(m)m" }
    return "\(m)m"
}
