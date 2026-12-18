import SwiftUI
import WidgetKit

/// What the app writes to ~/Library/Application Support/devcmd/widget.json.
struct WidgetData: Codable {
    struct Device: Codable, Identifiable {
        var name: String
        var online: Bool
        var cpu: Double?
        var mem: Double?
        var diskFree: Int64?
        var warnings: Int
        var history: [Double]
        var id: String { name }
    }
    struct Job: Codable, Identifiable {
        var title: String
        var running: Bool
        var ok: Bool?
        var id: String { title }
    }
    var updated: Date
    var devices: [Device]
    var jobs: [Job]

    static var file: URL {
        // The real home: inside the sandbox NSHomeDirectory() is the container.
        let home = getpwuid(getuid()).map { String(cString: $0.pointee.pw_dir) } ?? NSHomeDirectory()
        return URL(fileURLWithPath: home).appendingPathComponent("Library/Application Support/devcmd/widget.json")
    }

    static func load() -> WidgetData? {
        guard let d = try? Data(contentsOf: file) else { return nil }
        let dec = JSONDecoder()
        dec.dateDecodingStrategy = .secondsSince1970
        return try? dec.decode(WidgetData.self, from: d)
    }

    static let sample = WidgetData(updated: Date(), devices: [
        Device(name: "macbook", online: true, cpu: 0.42, mem: 0.7, diskFree: 80_000_000_000, warnings: 0, history: (0..<30).map { 0.3 + 0.2 * sin(Double($0) / 4) }),
        Device(name: "workstation", online: true, cpu: 0.08, mem: 0.3, diskFree: 500_000_000_000, warnings: 0, history: (0..<30).map { 0.05 + 0.05 * cos(Double($0) / 3) }),
    ], jobs: [Job(title: "test · workstation", running: true, ok: nil)])
}

struct Entry: TimelineEntry {
    let date: Date
    let data: WidgetData?
}

struct Provider: TimelineProvider {
    func placeholder(in context: Context) -> Entry { Entry(date: Date(), data: .sample) }
    func getSnapshot(in context: Context, completion: @escaping (Entry) -> Void) {
        completion(Entry(date: Date(), data: context.isPreview ? .sample : WidgetData.load() ?? .sample))
    }
    func getTimeline(in context: Context, completion: @escaping (Timeline<Entry>) -> Void) {
        // The app asks for a reload when something changes; otherwise every 5 minutes.
        completion(Timeline(entries: [Entry(date: Date(), data: WidgetData.load())], policy: .after(Date().addingTimeInterval(300))))
    }
}

struct Spark: View {
    let values: [Double]
    var body: some View {
        GeometryReader { g in
            let n = max(values.count - 1, 1)
            let pts = values.enumerated().map { i, v in CGPoint(x: g.size.width * CGFloat(i) / CGFloat(n), y: g.size.height * (1 - CGFloat(min(max(v, 0), 1)))) }
            ZStack {
                Path { p in
                    guard let f = pts.first else { return }
                    p.move(to: CGPoint(x: f.x, y: g.size.height))
                    pts.forEach { p.addLine(to: $0) }
                    p.addLine(to: CGPoint(x: pts.last?.x ?? 0, y: g.size.height))
                }
                .fill(Color.accentColor.opacity(0.2))
                Path { p in
                    guard let f = pts.first else { return }
                    p.move(to: f)
                    pts.dropFirst().forEach { p.addLine(to: $0) }
                }
                .stroke(Color.accentColor, lineWidth: 1.2)
            }
        }
    }
}

struct DevicesView: View {
    @Environment(\.widgetFamily) var family
    let entry: Entry

    var body: some View {
        if let data = entry.data {
            VStack(alignment: .leading, spacing: family == .systemSmall ? 6 : 8) {
                HStack {
                    Text("devcmd").font(.caption.weight(.semibold)).foregroundStyle(.secondary)
                    Spacer()
                    Text(data.updated, style: .time).font(.caption2).foregroundStyle(.tertiary)
                }
                ForEach(data.devices.prefix(family == .systemSmall ? 3 : (family == .systemLarge ? 8 : 4))) { d in
                    HStack(spacing: 6) {
                        Circle().fill(d.online ? Color.green : Color.secondary.opacity(0.4)).frame(width: 7, height: 7)
                        Text(d.name).font(.callout).lineLimit(1)
                        if d.warnings > 0 { Image(systemName: "exclamationmark.triangle.fill").font(.caption2).foregroundStyle(.orange) }
                        Spacer(minLength: 4)
                        if family != .systemSmall, d.history.count > 1 { Spark(values: d.history).frame(width: 70, height: 16) }
                        Text(d.cpu.map { "\(Int(($0 * 100).rounded())) %" } ?? "–").font(.callout.monospacedDigit()).foregroundStyle(.secondary)
                    }
                }
                if family != .systemSmall, !data.jobs.isEmpty {
                    Divider()
                    ForEach(data.jobs.prefix(family == .systemLarge ? 5 : 2)) { j in
                        Label(j.title, systemImage: j.running ? "hourglass" : (j.ok == true ? "checkmark.circle.fill" : "xmark.octagon.fill"))
                            .font(.caption).lineLimit(1)
                            .foregroundStyle(j.running ? Color.secondary : (j.ok == true ? Color.green : Color.red))
                    }
                }
                Spacer(minLength: 0)
            }
        } else {
            VStack(spacing: 6) {
                Image(systemName: "point.3.connected.trianglepath.dotted").font(.title2)
                Text("Open the devcmd app once").font(.caption).multilineTextAlignment(.center).foregroundStyle(.secondary)
            }
        }
    }
}

struct DevicesWidget: Widget {
    var body: some WidgetConfiguration {
        StaticConfiguration(kind: "devices", provider: Provider()) { entry in
            DevicesView(entry: entry).containerBackground(.fill.tertiary, for: .widget)
        }
        .configurationDisplayName("Devices")
        .description("Load of your devices and running builds.")
        .supportedFamilies([.systemSmall, .systemMedium, .systemLarge])
    }
}

@main
struct DevcmdWidgets: WidgetBundle {
    var body: some Widget { DevicesWidget() }
}
