import SwiftUI

struct DashboardView: View {
    @EnvironmentObject var store: Store

    var body: some View {
        PageScaffold(title: "Dashboard", subtitle: "\(store.overview.count) device(s)", symbol: "square.grid.2x2", tint: Theme.blue) {
            PillButton(title: "Refresh", symbol: "arrow.clockwise") { Task { await store.refresh() } }
        } content: {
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
                    Text("No paired devices yet").font(.system(size: 13, weight: .semibold)).foregroundStyle(Theme.text)
                    Text("Pair another computer to share repositories, build there, use its Docker engine and more.").font(.system(size: 12)).foregroundStyle(Theme.textDim)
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
                        Text(o.name).font(.system(size: 14, weight: .semibold)).foregroundStyle(Theme.text)
                        if o.isLocal { Chip(text: "this device") }
                    }
                    Text([o.platform, o.version.isEmpty ? nil : "devcmd \(o.version)"].compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: " · "))
                        .font(.system(size: 11)).foregroundStyle(Theme.textDim)
                }
                Spacer()
                StatusDot(color: o.online ? Theme.green : Theme.textFaint)
            }
            if let s = o.stats {
                HStack(spacing: 14) {
                    Meter(label: "CPU", value: s.cpuShare, detail: "\(Int(s.cpuShare * 100))% ×\(s.cpus)")
                    Meter(label: "MEM", value: s.memShare, detail: "\(humanBytes(s.memUsed))")
                    Meter(label: "DISK", value: s.diskShare, detail: "\(humanBytes(s.diskFree)) free")
                }
                HStack(spacing: 6) {
                    if let b = s.battery {
                        Chip(text: s.onBattery ? "\(b)% on battery" : "\(b)%", color: s.onBattery ? Theme.yellow : Theme.green, symbol: s.onBattery ? "battery.50" : "bolt.fill")
                    }
                    Chip(text: "up \(uptimeText(s.uptime))", symbol: "clock")
                    if s.jobs > 0 { Chip(text: "\(s.jobs) build job(s)", color: Theme.yellow, symbol: "gearshape.2") }
                    if o.acceptsBuilds { Chip(text: "builds", color: Theme.blue, symbol: "hammer") }
                }
            } else if let e = o.error {
                Text(e).font(.system(size: 12)).foregroundStyle(Theme.textFaint)
            }
            if let c = o.containers, !c.isEmpty {
                VStack(alignment: .leading, spacing: 5) {
                    Text("CONTAINERS · \(c.filter { $0.b == "running" }.count)/\(c.count) running").font(.system(size: 10, weight: .semibold)).foregroundStyle(Theme.textFaint)
                    FlowChips(items: c.prefix(8).map { ($0.a, $0.b == "running" ? Theme.green : Theme.textFaint) })
                }
            }
            if let d = o.devServers, !d.isEmpty {
                VStack(alignment: .leading, spacing: 5) {
                    Text("DEV SERVERS").font(.system(size: 10, weight: .semibold)).foregroundStyle(Theme.textFaint)
                    FlowChips(items: d.prefix(8).map { (":\($0.a) \($0.b)", Theme.cyan) })
                }
            }
            if !o.vaults.isEmpty {
                VStack(alignment: .leading, spacing: 5) {
                    Text("VAULTS").font(.system(size: 10, weight: .semibold)).foregroundStyle(Theme.textFaint)
                    ForEach(o.vaults, id: \.name) { v in
                        HStack(spacing: 6) {
                            StatusDot(color: v.error != nil ? Theme.red : (v.conflicts > 0 ? Theme.yellow : Theme.green), size: 6)
                            Text(v.name).font(.system(size: 12)).foregroundStyle(Theme.text)
                            Text(v.error ?? "synced \(relativeTime(v.lastSync))").font(.system(size: 11)).foregroundStyle(Theme.textFaint).lineLimit(1)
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
        .padding(14)
        .background(RoundedRectangle(cornerRadius: 12, style: .continuous).fill(Color.white.opacity(hover ? 0.06 : 0.04)))
        .overlay(RoundedRectangle(cornerRadius: 12, style: .continuous).strokeBorder(Color.white.opacity(0.07)))
        .onHover { hover = $0 }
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
