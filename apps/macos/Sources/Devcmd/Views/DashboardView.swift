import Charts
import SwiftUI

struct DashboardView: View {
    @EnvironmentObject var store: Store

    private var subtitleText: String? {
        guard !store.overview.isEmpty else { return nil }
        let total = store.overview.count
        let online = store.overview.filter { $0.isLocal || $0.online }.count
        if total == 1 { return "1 device" }
        return "\(plural(total, "device")) · \(online) online"
    }

    var body: some View {
        PageScaffold(title: "Dashboard", subtitle: subtitleText, symbol: "square.grid.2x2", tint: Theme.blue) {
        } content: {
            if let u = store.update, u.available {
                CalloutBanner(
                    symbol: "arrow.down.circle.fill",
                    title: "devcmd \(u.latest ?? "") is available",
                    detail: u.homebrew
                        ? "Installed with Homebrew: run brew upgrade devcmd"
                        : "Updates devcmd, this app and every paired device that is online.",
                    tint: .accentColor
                ) {
                    if store.updating { ProgressView().controlSize(.small) }
                    if !u.homebrew {
                        PillButton(title: "Update", symbol: "arrow.down.circle", prominent: true, disabled: store.updating) {
                            store.installUpdate()
                        }
                        .controlSize(.small)
                    }
                }
            }
            if store.overview.isEmpty {
                if let e = store.loadError {
                    EmptyHint(symbol: "exclamationmark.triangle", title: "devcmd is not reachable", detail: e) {
                        PillButton(title: "Retry", symbol: "arrow.clockwise") { store.reloadAll() }
                    }
                } else {
                    LoadingHint(title: "Loading devices…", detail: "Checking this device and paired peers.")
                }
            }
            LazyVGrid(columns: [GridItem(.adaptive(minimum: 360), spacing: 16, alignment: .top)], spacing: 16) {
                ForEach(store.overview) { o in DeviceCard(o: o) }
            }
            if store.peers.isEmpty, store.state != nil {
                Card {
                    HStack(spacing: 14) {
                        IconWell(symbol: "desktopcomputer.and.macbook", tint: Theme.blue, size: 40)
                        VStack(alignment: .leading, spacing: 3) {
                            Text("No paired devices yet").font(.headline)
                            Text("Pair another computer to share repositories, offload builds, use its Docker engine and sync folders.")
                                .font(.callout)
                                .foregroundStyle(.secondary)
                        }
                        Spacer(minLength: 12)
                        PillButton(title: "Pair a Device…", symbol: "plus", prominent: true) { store.open(.security) }
                    }
                }
            }
        }
    }
}

struct DeviceCard: View {
    @EnvironmentObject var store: Store
    let o: Overview
    var showOpenButton = true
    @State private var hover = false

    private var isReachable: Bool { o.isLocal || o.online }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 10) {
                IconWell(
                    symbol: o.platform.contains("macos") ? "laptopcomputer" : "desktopcomputer",
                    tint: isReachable ? Theme.blue : .secondary,
                    size: 34
                )
                VStack(alignment: .leading, spacing: 2) {
                    HStack(spacing: 6) {
                        Text(o.name)
                            .font(.headline)
                            .foregroundStyle(.primary)
                            .lineLimit(1)
                        if o.isLocal { Chip(text: "This device") }
                    }
                    Text([o.platform, o.version.isEmpty ? nil : "devcmd \(o.version)"].compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: " · "))
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                }
                Spacer(minLength: 8)
                HStack(spacing: 5) {
                    StatusDot(color: isReachable ? Theme.green : Color.secondary.opacity(0.45), size: 7)
                    Text(isReachable ? "Online" : "Offline")
                        .font(.caption.weight(.medium))
                        .foregroundStyle(isReachable ? .secondary : .tertiary)
                }
                .padding(.horizontal, 8)
                .padding(.vertical, 3)
                .background(Capsule().fill(Color.primary.opacity(0.05)))
            }

            if let s = o.stats {
                HStack(spacing: 10) {
                    RingGauge(label: "CPU", value: s.cpuShare, detail: plural(s.cpus, "core"))
                    RingGauge(label: "Memory", value: s.memShare, detail: "\(humanBytes(s.memUsed)) used")
                    RingGauge(label: "Disk", value: s.diskShare, detail: "\(humanBytes(s.diskFree)) free")
                }
                .padding(.vertical, 10)
                .padding(.horizontal, 8)
                .background(RoundedRectangle(cornerRadius: 8, style: .continuous).fill(Color.primary.opacity(0.025)))
                .overlay(RoundedRectangle(cornerRadius: 8, style: .continuous).strokeBorder(Color.primary.opacity(0.05), lineWidth: 0.5))

                FlowLayout(spacing: 6) {
                    if let b = s.battery {
                        Chip(
                            text: s.onBattery ? "\(b)% battery" : "\(b)%",
                            color: s.onBattery ? (b < 20 ? Theme.red : Theme.yellow) : Theme.green,
                            symbol: s.onBattery ? "battery.50" : "bolt.fill"
                        )
                    }
                    Chip(text: "up \(uptimeText(s.uptime))", symbol: "clock")
                    if s.jobs > 0 { Chip(text: plural(s.jobs, "build job"), color: Theme.yellow, symbol: "gearshape.2") }
                    if o.acceptsBuilds { Chip(text: "Builds", color: Theme.blue, symbol: "hammer") }
                    if s.throttled == true { Chip(text: "Throttled", color: Theme.red, symbol: "thermometer.high") }
                }

                if let h = o.history, h.count > 1 {
                    LoadChart(samples: h)
                }
            } else if let e = o.error {
                CalloutBanner(symbol: "wifi.slash", title: "Device unreachable", detail: e, tint: .secondary)
            }

            ForEach(o.warnings ?? []) { w in WarningRow(warning: w) }

            if let c = o.containers, !c.isEmpty {
                Divider()
                VStack(alignment: .leading, spacing: 6) {
                    sectionLink(title: "Containers", meta: "\(c.filter { $0.b == "running" }.count)/\(c.count) running", page: .docker)
                    let shown = c.prefix(8).map { ($0.a, $0.b == "running" ? Theme.green : Color.secondary) }
                    let extra = c.count > 8 ? [("+\(c.count - 8) more", Color.secondary)] : []
                    FlowChips(items: shown + extra)
                }
            }

            if let d = o.devServers, !d.isEmpty {
                Divider()
                VStack(alignment: .leading, spacing: 6) {
                    sectionLink(title: "Dev Servers", meta: "\(d.count)", page: .ports)
                    let shown = d.prefix(8).map { (":\($0.a) \($0.b)", Theme.cyan) }
                    let extra = d.count > 8 ? [("+\(d.count - 8) more", Color.secondary)] : []
                    FlowChips(items: shown + extra)
                }
            }

            if !o.vaults.isEmpty {
                Divider()
                VStack(alignment: .leading, spacing: 6) {
                    sectionLink(title: "Vaults", meta: "\(o.vaults.count)", page: .vaults)
                    ForEach(o.vaults, id: \.name) { v in
                        HStack(spacing: 6) {
                            StatusDot(color: v.error != nil ? Theme.red : (v.conflicts > 0 ? Theme.yellow : Theme.green), size: 6)
                            Text(v.name).font(.callout.weight(.medium)).foregroundStyle(.primary)
                            Text(v.error ?? "synced \(relativeTime(v.lastSync))")
                                .font(.caption)
                                .foregroundStyle(v.error != nil ? AnyShapeStyle(Theme.red) : AnyShapeStyle(.secondary))
                                .lineLimit(1)
                                .truncationMode(.tail)
                            Spacer(minLength: 4)
                            if v.conflicts > 0 {
                                Chip(text: plural(v.conflicts, "conflict"), color: Theme.yellow)
                            }
                        }
                    }
                }
            }

            Divider()
            HStack(spacing: 8) {
                if showOpenButton {
                    PillButton(title: "Details", symbol: "arrow.up.right") {
                        store.open(.device(o.slug ?? "local"))
                    }
                }
                PillButton(title: "Shell", symbol: "terminal") {
                    CLI.openInTerminal(o.isLocal ? ["shell"] : ["shell", "--on", o.slug ?? ""], title: "shell · \(o.name)")
                }
                if !o.isLocal && !o.online, let slug = o.slug {
                    PillButton(title: "Wake", symbol: "power") {
                        store.run("wake \(o.name)", ["wake", slug], icon: "power", refreshAfter: true)
                    }
                }
                Spacer(minLength: 0)
            }
            .controlSize(.small)
        }
        .padding(16)
        .surface(hover: showOpenButton && hover)
        .onHover { hover = $0 }
        .contextMenu {
            if showOpenButton {
                Button("Open Device Details") { store.open(.device(o.slug ?? "local")) }
            }
            Button("Open Shell in Terminal") {
                CLI.openInTerminal(o.isLocal ? ["shell"] : ["shell", "--on", o.slug ?? ""], title: "shell · \(o.name)")
            }
            if !o.isLocal, let slug = o.slug {
                Divider()
                Button("Send Clipboard") { Task { await store.clipboard(to: slug) } }
                Button("Fetch Clipboard") { Task { await store.clipboard(from: slug) } }
                if !o.online {
                    Button("Wake") { store.run("wake \(o.name)", ["wake", slug], icon: "power", refreshAfter: true) }
                }
            }
        }
    }

    private func sectionLink(title: String, meta: String, page: Page) -> some View {
        Button { store.open(page) } label: {
            HStack(spacing: 5) {
                Text(title).font(.caption.weight(.semibold)).foregroundStyle(.secondary)
                Text("·").foregroundStyle(.tertiary)
                Text(meta).font(.caption.monospacedDigit()).foregroundStyle(.tertiary)
                Spacer()
                Image(systemName: "chevron.right").font(.system(size: 9, weight: .semibold)).foregroundStyle(.tertiary)
            }
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .help("Open \(title)")
    }
}

/// A warning of a device with what to do about it.
struct WarningRow: View {
    let warning: HealthWarning
    var body: some View {
        HStack(alignment: .top, spacing: 8) {
            Image(systemName: warning.symbol)
                .foregroundStyle(.orange)
                .frame(width: 18)
                .padding(.top, 1)
            VStack(alignment: .leading, spacing: 2) {
                Text(warning.message).font(.callout.weight(.medium))
                Text(warning.hint).font(.caption).foregroundStyle(.secondary).textSelection(.enabled)
            }
            Spacer(minLength: 0)
        }
        .padding(10)
        .background(RoundedRectangle(cornerRadius: 8, style: .continuous).fill(Color.orange.opacity(0.1)))
        .overlay(RoundedRectangle(cornerRadius: 8, style: .continuous).strokeBorder(Color.orange.opacity(0.24), lineWidth: 0.75))
    }
}

/// CPU and memory of the last hour.
struct LoadChart: View {
    let samples: [Sample]
    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 10) {
                Text("Last hour")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.secondary)
                Spacer()
                HStack(spacing: 4) {
                    Circle().fill(Color.accentColor).frame(width: 6, height: 6)
                    Text("CPU").font(.caption2).foregroundStyle(.secondary)
                }
                HStack(spacing: 4) {
                    RoundedRectangle(cornerRadius: 1).fill(Theme.magenta).frame(width: 8, height: 2)
                    Text("Memory").font(.caption2).foregroundStyle(.secondary)
                }
            }
            Chart {
                ForEach(samples) { s in
                    AreaMark(x: .value("Time", s.date), y: .value("Share", s.cpu), series: .value("Kind", "CPU"))
                        .interpolationMethod(.monotone)
                        .foregroundStyle(
                            LinearGradient(
                                colors: [Color.accentColor.opacity(0.26), Color.accentColor.opacity(0.02)],
                                startPoint: .top,
                                endPoint: .bottom
                            )
                        )
                    LineMark(x: .value("Time", s.date), y: .value("Share", s.cpu), series: .value("Kind", "CPU"))
                        .interpolationMethod(.monotone)
                        .foregroundStyle(Color.accentColor)
                        .lineStyle(StrokeStyle(lineWidth: 1.5))
                    LineMark(x: .value("Time", s.date), y: .value("Share", s.mem), series: .value("Kind", "Memory"))
                        .interpolationMethod(.monotone)
                        .foregroundStyle(Theme.magenta.opacity(0.85))
                        .lineStyle(StrokeStyle(lineWidth: 1.1, dash: [3, 2]))
                }
            }
            .chartYScale(domain: 0...1)
            .chartYAxis {
                AxisMarks(values: [0, 0.5, 1]) { v in
                    AxisGridLine(stroke: StrokeStyle(lineWidth: 0.5, dash: [2, 3]))
                    AxisValueLabel {
                        if let d = v.as(Double.self) {
                            Text(verbatim: "\(Int(d * 100))%")
                                .font(.caption2.monospacedDigit())
                                .foregroundStyle(.tertiary)
                        }
                    }
                }
            }
            .chartXAxis {
                AxisMarks(values: .stride(by: .minute, count: 15)) { _ in
                    AxisGridLine(stroke: StrokeStyle(lineWidth: 0.5, dash: [2, 3]))
                    AxisValueLabel(format: .dateTime.hour().minute())
                        .font(.caption2.monospacedDigit())
                }
            }
            .chartLegend(.hidden)
            .frame(height: 82)
        }
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("CPU and memory utilization over the last hour")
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
