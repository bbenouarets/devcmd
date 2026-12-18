import Charts
import SwiftUI

/// The menu bar extra: devices, warnings, running commands and quick actions –
/// without the main window.
struct MenuBarView: View {
    @EnvironmentObject var store: Store
    @Environment(\.openWindow) private var openWindow

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack {
                Image(nsImage: AppIcon.image(size: 64) ?? NSImage()).resizable().frame(width: 20, height: 20)
                Text("devcmd").font(.headline)
                Spacer()
                if store.loading { ProgressView().controlSize(.small) }
                Button { store.reloadAll() } label: { Image(systemName: "arrow.clockwise") }
                    .buttonStyle(.borderless).help("Refresh")
            }
            .padding(.horizontal, 12).padding(.vertical, 10)
            Divider()

            if let u = store.update, u.available {
                Button { store.installUpdate() } label: {
                    Label("Update to devcmd \(u.latest ?? "")", systemImage: "arrow.down.circle.fill")
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
                .buttonStyle(.borderless)
                .foregroundStyle(Color.accentColor)
                .disabled(store.updating)
                .padding(.horizontal, 12).padding(.vertical, 8)
                Divider()
            }

            VStack(alignment: .leading, spacing: 2) {
                ForEach(store.overview) { d in
                    MenuDeviceRow(device: d) { show(.device(d.isLocal ? "local" : d.id)) }
                }
                if store.overview.isEmpty {
                    Text(store.loadError ?? "Loading…").foregroundStyle(.secondary).padding(8)
                }
            }
            .padding(6)

            let warnings = store.overview.flatMap { d in (d.warnings ?? []).map { (d.name, $0) } }
            if !warnings.isEmpty {
                Divider()
                VStack(alignment: .leading, spacing: 6) {
                    ForEach(warnings, id: \.1.id) { name, w in
                        Label {
                            VStack(alignment: .leading, spacing: 1) {
                                Text("\(name): \(w.message)").font(.callout)
                                Text(w.hint).font(.caption).foregroundStyle(.secondary)
                            }
                        } icon: {
                            Image(systemName: w.symbol).foregroundStyle(.orange)
                        }
                    }
                }
                .padding(12)
            }

            let running = store.sessions.filter(\.running)
            if !running.isEmpty {
                Divider()
                VStack(alignment: .leading, spacing: 4) {
                    ForEach(running) { s in
                        HStack(spacing: 8) {
                            ProgressView().controlSize(.mini)
                            Text(s.title).lineLimit(1)
                            Spacer()
                            Button { s.stop() } label: { Image(systemName: "stop.fill") }.buttonStyle(.borderless).help("Stop")
                        }
                    }
                }
                .padding(12)
            }

            Divider()
            VStack(alignment: .leading, spacing: 2) {
                peerMenu("Send Clipboard to", symbol: "doc.on.clipboard") { p in Task { await store.clipboard(to: p.slug) } }
                peerMenu("Get Clipboard from", symbol: "arrow.down.doc") { p in Task { await store.clipboard(from: p.slug) } }
                peerMenu("Open Shell on", symbol: "terminal") { p in CLI.openInTerminal(["shell", "--on", p.slug], title: "shell · \(p.name)") }
                peerMenu("Forward Dev Servers of", symbol: "arrow.left.arrow.right") { p in
                    store.run("forward --auto \(p.name)", ["forward", "--on", p.slug, "--auto"], icon: "arrow.left.arrow.right")
                }
            }
            .padding(6)
            Divider()
            HStack {
                Button("Open devcmd") { show(nil) }
                Spacer()
                Button("Quit") { NSApp.terminate(nil) }
            }
            .buttonStyle(.borderless)
            .padding(.horizontal, 12).padding(.vertical, 10)
        }
        .frame(width: 340)
    }

    private func show(_ page: Page?) {
        openWindow(id: "main")
        NSApp.activate(ignoringOtherApps: true)
        if let page { store.open(page) }
    }

    private func peerMenu(_ title: String, symbol: String, action: @escaping (Peer) -> Void) -> some View {
        Menu {
            ForEach(store.peers) { p in
                Button(p.name + (store.online(p.slug) ? "" : " (offline)")) { action(p) }
            }
        } label: {
            Label(title, systemImage: symbol)
        }
        .menuStyle(.borderlessButton)
        .menuIndicator(.visible)
        .disabled(store.peers.isEmpty)
        .padding(.horizontal, 6).padding(.vertical, 4)
    }
}

struct MenuDeviceRow: View {
    let device: Overview
    let action: () -> Void
    @State private var hover = false

    var body: some View {
        Button(action: action) {
            HStack(spacing: 8) {
                StatusDot(color: device.online || device.isLocal ? .green : Color.secondary.opacity(0.4), size: 8)
                Text(device.name).lineLimit(1)
                if !(device.warnings ?? []).isEmpty {
                    Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(.orange).imageScale(.small)
                }
                Spacer()
                if let h = device.history, h.count > 1 {
                    LoadSparkline(samples: h).frame(width: 60, height: 16)
                }
                if let st = device.stats {
                    Text(verbatim: "\(Int((st.cpuShare * 100).rounded())) %")
                        .font(.callout.monospacedDigit()).foregroundStyle(.secondary).frame(width: 44, alignment: .trailing)
                } else {
                    Text("offline").font(.callout).foregroundStyle(.tertiary)
                }
            }
            .padding(.horizontal, 8).padding(.vertical, 5)
            .background(RoundedRectangle(cornerRadius: 5).fill(hover ? Color.primary.opacity(0.08) : .clear))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { hover = $0 }
    }
}

/// CPU of the last hour as a small area chart.
struct LoadSparkline: View {
    let samples: [Sample]
    var body: some View {
        Chart(samples) { s in
            AreaMark(x: .value("Time", s.date), y: .value("CPU", s.cpu))
                .foregroundStyle(Color.accentColor.opacity(0.25))
            LineMark(x: .value("Time", s.date), y: .value("CPU", s.cpu))
                .foregroundStyle(Color.accentColor)
                .lineStyle(StrokeStyle(lineWidth: 1.2))
        }
        .chartYScale(domain: 0...1)
        .chartXAxis(.hidden)
        .chartYAxis(.hidden)
        .chartLegend(.hidden)
    }
}
