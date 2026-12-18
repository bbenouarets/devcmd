import Foundation
import WidgetKit

/// Writes what the widgets show to ~/Library/Application Support/devcmd/widget.json
/// (the sandboxed widget may read that folder) and asks them to reload.
@MainActor
enum WidgetFeed {
    private struct Device: Encodable {
        var name: String
        var online: Bool
        var cpu: Double?
        var mem: Double?
        var diskFree: Int64?
        var warnings: Int
        var history: [Double]
    }
    private struct Job: Encodable {
        var title: String
        var running: Bool
        var ok: Bool?
    }
    private struct Payload: Encodable {
        var updated: Date
        var devices: [Device]
        var jobs: [Job]
    }

    private static var lastReload = Date.distantPast
    private static var lastSignature = ""

    static var file: URL {
        FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent("Library/Application Support/devcmd/widget.json")
    }

    static func write(_ store: Store) {
        guard !snapshotMode else { return }
        let devices = store.overview.map { o in
            Device(name: o.name, online: o.isLocal || o.online, cpu: o.stats?.cpuShare, mem: o.stats?.memShare, diskFree: o.stats?.diskFree,
                   warnings: o.warnings?.count ?? 0, history: (o.history ?? []).suffix(30).map(\.cpu))
        }
        let jobs = store.sessions.suffix(5).reversed().map { s in
            Job(title: s.title, running: s.running, ok: s.exitCode.map { $0 == 0 })
        }
        let payload = Payload(updated: Date(), devices: devices, jobs: Array(jobs))
        let enc = JSONEncoder()
        enc.dateEncodingStrategy = .secondsSince1970
        guard let data = try? enc.encode(payload) else { return }
        try? FileManager.default.createDirectory(at: file.deletingLastPathComponent(), withIntermediateDirectories: true)
        try? data.write(to: file, options: .atomic)
        // Reload right away when devices or jobs change, else at most every 2 minutes.
        let signature = devices.map { "\($0.name)\($0.online)\($0.warnings)" }.joined() + jobs.map { "\($0.title)\($0.running)" }.joined()
        if signature != lastSignature || Date().timeIntervalSince(lastReload) > 120 {
            lastSignature = signature
            lastReload = Date()
            WidgetCenter.shared.reloadAllTimelines()
        }
    }
}
