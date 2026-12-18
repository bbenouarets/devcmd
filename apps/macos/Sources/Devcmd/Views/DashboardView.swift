import Charts
import SwiftUI

struct DashboardView: View {
    @EnvironmentObject var store: Store

    var body: some View {
        PageScaffold(title: "Dashboard", subtitle: "\(store.overview.count) device(s)", symbol: "square.grid.2x2", tint: Theme.blue) {
        } content: {
            if let u = store.update, u.available {
                HStack(spacing: 10) {
                    Image(systemName: "arrow.down.circle.fill").font(.title2).foregroundStyle(Color.accentColor)
                    VStack(alignment: .leading, spacing: 1) {
                        Text("devcmd \(u.latest ?? "") is available").font(.headline)
                        Text(u.homebrew ? "Installed with Homebrew: brew upgrade devcmd" : "Updates devcmd, this app and every paired device that is online.").font(.callout).foregroundStyle(.secondary)
                    }
                    Spacer()
                    if store.updating { ProgressView().controlSize(.small) }
                    if !u.homebrew {
                        PillButton(title: "Update", symbol: "arrow.down.circle", prominent: true, disabled: store.updating) { store.installUpdate() }
                    }
                }
                .padding(14)
                .surface()
            }
            if store.overview.isEmpty {
                if let e = store.loadError {
                    EmptyHint(symbol: "exclamationmark.triangle", title: "devcmd is not reachable", detail: e)
                } else {
                    EmptyHint(symbol: "hourglass", title: "Loading devices…")
                }
            }
            LazyVGrid(columns: [GridItem(.adaptive(minimum: 340), spacing: 14, alignment: .top)], spacing: 14) {
                ForEach(store.overview) { o in DeviceCard(o: o) }
            }
            if store.peers.isEmpty, store.state != nil {
                Card {
                    Text("No paired devices yet").font(.headline).foregroundStyle(Theme.text)
                    Text("Pair another computer to share repositories, build there, use its Docker engine and more.").font(.body).foregroundStyle(Theme.textDim)
                    PillButton(title: "Pair a device", symbol: "plus", prominent: true) { store.open(.security) }
                }
            }
        }
    }
}

struct DeviceCard: View {
    @EnvironmentObject var store: Store
    let o: Overview
    @State private var hover = false

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 10) {
                Image(systemName: o.platform.contains("macos") ? "laptopcomputer" : "desktopcomputer")
                    .font(.system(size: 18)).foregroundStyle(o.online ? Theme.blue : Theme.textFaint)
                VStack(alignment: .leading, spacing: 1) {
                    HStack(spacing: 6) {
                        Text(o.name).font(.title3.weight(.semibold)).foregroundStyle(Theme.text)
                        if o.isLocal { Chip(text: "this device") }
                    }
                    Text([o.platform, o.version.isEmpty ? nil : "devcmd \(o.version)"].compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: " · "))
                        .font(.subheadline).foregroundStyle(Theme.textDim)
                }
                Spacer()
                StatusDot(color: o.online ? Theme.green : Theme.textFaint)
            }
            if let s = o.stats {
                HStack(spacing: 8) {
                    RingGauge(label: "CPU", value: s.cpuShare, detail: "\(s.cpus) cores")
                    RingGauge(label: "Memory", value: s.memShare, detail: humanBytes(s.memUsed))
                    RingGauge(label: "Disk", value: s.diskShare, detail: "\(humanBytes(s.diskFree)) free")
                }
                .frame(maxWidth: 440)
                .padding(.vertical, 4)
                HStack(spacing: 6) {
                    if let b = s.battery {
                        Chip(text: s.onBattery ? "\(b)% on battery" : "\(b)%", color: s.onBattery ? Theme.yellow : Theme.green, symbol: s.onBattery ? "battery.50" : "bolt.fill")
                    }
                    Chip(text: "up \(uptimeText(s.uptime))", symbol: "clock")
                    if s.jobs > 0 { Chip(text: "\(s.jobs) build job(s)", color: Theme.yellow, symbol: "gearshape.2") }
                    if o.acceptsBuilds { Chip(text: "builds", color: Theme.blue, symbol: "hammer") }
                    if s.throttled == true { Chip(text: "throttled", color: Theme.red, symbol: "thermometer.high") }
                }
                if let h = o.history, h.count > 1 {
                    LoadChart(samples: h).frame(height: 70)
                }
            } else if let e = o.error {
                Text(e).font(.body).foregroundStyle(Theme.textFaint)
            }
            ForEach(o.warnings ?? []) { w in WarningRow(warning: w) }
            if let c = o.containers, !c.isEmpty {
                VStack(alignment: .leading, spacing: 5) {
                    Text("Containers · \(c.filter { $0.b == "running" }.count)/\(c.count) running").font(.subheadline.weight(.semibold)).foregroundStyle(.secondary)
                    FlowChips(items: c.prefix(8).map { ($0.a, $0.b == "running" ? Theme.green : Theme.textFaint) })
                }
            }
            if let d = o.devServers, !d.isEmpty {
                VStack(alignment: .leading, spacing: 5) {
                    Text("Dev Servers").font(.subheadline.weight(.semibold)).foregroundStyle(.secondary)
                    FlowChips(items: d.prefix(8).map { (":\($0.a) \($0.b)", Theme.cyan) })
                }
            }
            if !o.vaults.isEmpty {
                VStack(alignment: .leading, spacing: 5) {
                    Text("Vaults").font(.subheadline.weight(.semibold)).foregroundStyle(.secondary)
                    ForEach(o.vaults, id: \.name) { v in
                        HStack(spacing: 6) {
                            StatusDot(color: v.error != nil ? Theme.red : (v.conflicts > 0 ? Theme.yellow : Theme.green), size: 6)
                            Text(v.name).font(.body).foregroundStyle(Theme.text)
                            Text(v.error ?? "synced \(relativeTime(v.lastSync))").font(.subheadline).foregroundStyle(Theme.textFaint).lineLimit(1)
                            if v.conflicts > 0 { Chip(text: "\(v.conflicts) conflict(s)", color: Theme.yellow) }
                        }
                    }
                }
            }
            HStack(spacing: 6) {
                PillButton(title: "Open", symbol: "arrow.up.right") { store.open(.device(o.slug ?? "local")) }
                PillButton(title: "Shell", symbol: "terminal") {
                    CLI.openInTerminal(o.isLocal ? ["shell"] : ["shell", "--on", o.slug ?? ""], title: "shell · \(o.name)")
                }
                if !o.isLocal && !o.online, let slug = o.slug {
                    PillButton(title: "Wake", symbol: "power") { store.run("wake \(o.name)", ["wake", slug], icon: "power", refreshAfter: true) }
                }
            }
        }
        .padding(16)
        .surface(hover: hover)
        .onHover { hover = $0 }
    }
}

/// A warning of a device with what to do about it.
struct WarningRow: View {
    let warning: HealthWarning
    var body: some View {
        HStack(alignment: .top, spacing: 8) {
            Image(systemName: warning.symbol).foregroundStyle(.orange).frame(width: 18)
            VStack(alignment: .leading, spacing: 1) {
                Text(warning.message).font(.callout.weight(.medium))
                Text(warning.hint).font(.caption).foregroundStyle(.secondary).textSelection(.enabled)
            }
            Spacer(minLength: 0)
        }
        .padding(8)
        .background(RoundedRectangle(cornerRadius: 7, style: .continuous).fill(Color.orange.opacity(0.1)))
    }
}

/// CPU and memory of the last hour.
struct LoadChart: View {
    let samples: [Sample]
    var body: some View {
        Chart {
            ForEach(samples) { s in
                AreaMark(x: .value("Time", s.date), y: .value("Share", s.cpu), series: .value("Kind", "CPU"))
                    .foregroundStyle(Color.accentColor.opacity(0.18))
                LineMark(x: .value("Time", s.date), y: .value("Share", s.cpu), series: .value("Kind", "CPU"))
                    .foregroundStyle(Color.accentColor)
                LineMark(x: .value("Time", s.date), y: .value("Share", s.mem), series: .value("Kind", "Memory"))
                    .foregroundStyle(Color.purple.opacity(0.8))
                    .lineStyle(StrokeStyle(lineWidth: 1, dash: [3, 2]))
            }
        }
        .chartYScale(domain: 0...1)
        .chartYAxis {
            AxisMarks(values: [0, 0.5, 1]) { v in
                AxisGridLine()
                AxisValueLabel { if let d = v.as(Double.self) { Text(verbatim: "\(Int(d * 100)) %").font(.caption2) } }
            }
        }
        .chartXAxis {
            AxisMarks(values: .stride(by: .minute, count: 15)) { _ in
                AxisGridLine()
                AxisValueLabel(format: .dateTime.hour().minute()).font(.caption2)
            }
        }
        .chartForegroundStyleScale(["CPU": Color.accentColor, "Memory": Color.purple])
        .chartLegend(position: .top, alignment: .leading, spacing: 8)
    }
}

/// Chips that wrap to new lines.
struct FlowChips: View {
    let items: [(String, Color)]
    var body: some View {
        FlowLayout(spacing: 5) {
            ForEach(Array(items.enumerated()), id: \.offset) { _, it in
                Chip(text: it.0, color: it.1)
            }
        }
    }
}

struct FlowLayout: Layout {
    var spacing: CGFloat = 6

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let width = proposal.width ?? 400
        var x: CGFloat = 0, y: CGFloat = 0, row: CGFloat = 0
        for v in subviews {
            let s = v.sizeThatFits(.unspecified)
            if x + s.width > width, x > 0 { x = 0; y += row + spacing; row = 0 }
            x += s.width + spacing
            row = max(row, s.height)
        }
        return CGSize(width: width, height: y + row)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        var x = bounds.minX, y = bounds.minY, row: CGFloat = 0
        for v in subviews {
            let s = v.sizeThatFits(.unspecified)
            if x + s.width > bounds.maxX, x > bounds.minX { x = bounds.minX; y += row + spacing; row = 0 }
            v.place(at: CGPoint(x: x, y: y), proposal: ProposedViewSize(s))
            x += s.width + spacing
            row = max(row, s.height)
        }
    }
}
