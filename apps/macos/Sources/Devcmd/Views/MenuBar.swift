import Charts
import SwiftUI

/// The menu bar extra: devices, warnings, running commands and quick actions –
/// without the main window.
struct MenuBarView: View {
    @EnvironmentObject var store: Store
    @Environment(\.openWindow) private var openWindow

    private var onlineSummary: String? {
        guard !store.overview.isEmpty else { return nil }
        let online = store.overview.filter { $0.isLocal || $0.online }.count
        return "\(online)/\(store.overview.count) online"
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            HStack(spacing: 8) {
                Image(nsImage: AppIcon.image(size: 64) ?? NSImage())
                    .resizable()
                    .frame(width: 22, height: 22)
                VStack(alignment: .leading, spacing: 0) {
                    Text("devcmd").font(.headline)
                    if let summary = onlineSummary {
                        Text(summary).font(.caption2.monospacedDigit()).foregroundStyle(.secondary)
                    }
                }
                Spacer()
                if store.loading { ProgressView().controlSize(.mini) }
                IconButton(symbol: "arrow.clockwise", help: "Refresh") { store.reloadAll() }
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 10)
            Divider()

            if let u = store.update, u.available {
                MenuActionButton(
                    title: "Update to devcmd \(u.latest ?? "")",
                    symbol: "arrow.down.circle.fill",
                    tint: .accentColor,
                    disabled: store.updating
                ) {
                    store.installUpdate()
                }
                .padding(6)
                Divider()
            }

            VStack(alignment: .leading, spacing: 2) {
                ForEach(store.overview) { d in
                    MenuDeviceRow(device: d) { show(.device(d.isLocal ? "local" : d.id)) }
                }
                if store.overview.isEmpty {
                    HStack(spacing: 8) {
                        if store.loadError == nil { ProgressView().controlSize(.small) }
                        Text(store.loadError ?? "Loading devices…")
                            .font(.callout)
                            .foregroundStyle(.secondary)
                    }
                    .padding(10)
                }
            }
            .padding(6)

            let warnings = store.overview.flatMap { d in (d.warnings ?? []).map { (d, $0) } }
            if !warnings.isEmpty {
                Divider()
                VStack(alignment: .leading, spacing: 4) {
                    ForEach(Array(warnings.enumerated()), id: \.offset) { _, pair in
                        let (device, w) = pair
                        MenuWarningRow(deviceName: device.name, warning: w) {
                            show(.device(device.isLocal ? "local" : device.id))
                        }
                    }
                }
                .padding(6)
            }

            let running = store.sessions.filter(\.running)
            if !running.isEmpty {
                Divider()
                VStack(alignment: .leading, spacing: 4) {
                    Text("Running")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(.secondary)
                        .padding(.horizontal, 8)
                        .padding(.top, 2)
                    ForEach(running) { s in
                        MenuRunningRow(session: s, onOpen: {
                            store.activeSession = s.id
                            store.panelOpen = true
                            show(nil)
                        }, onStop: {
                            s.stop()
                        })
                    }
                }
                .padding(6)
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
            HStack(spacing: 4) {
                MenuFooterButton(title: "Open devcmd") { show(nil) }
                Spacer()
                SettingsLink {
                    Text("Settings…")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                        .padding(.horizontal, 8)
                        .padding(.vertical, 4)
                }
                .buttonStyle(.plain)
                .simultaneousGesture(TapGesture().onEnded {
                    NSApp.activate(ignoringOtherApps: true)
                })
                MenuFooterButton(title: "Quit") { NSApp.terminate(nil) }
            }
            .padding(.horizontal, 6)
            .padding(.vertical, 6)
        }
        .frame(width: 344)
    }

    private func show(_ page: Page?) {
        openWindow(id: "main")
        NSApp.activate(ignoringOtherApps: true)
        if let page { store.open(page) }
    }

    private func peerMenu(_ title: String, symbol: String, action: @escaping (Peer) -> Void) -> some View {
        MenuPeerRow(title: title, symbol: symbol, peers: store.peers, isOnline: { store.online($0.slug) }, action: action)
    }
}

private struct MenuActionButton: View {
    let title: String
    let symbol: String
    var tint: Color = .primary
    var disabled = false
    let action: () -> Void
    @State private var hover = false

    var body: some View {
        Button(action: action) {
            HStack(spacing: 8) {
                Image(systemName: symbol).foregroundStyle(tint).frame(width: 18)
                Text(title).font(.callout.weight(.medium)).foregroundStyle(tint)
                Spacer()
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 6)
            .background(RoundedRectangle(cornerRadius: 6, style: .continuous).fill(hover ? tint.opacity(0.12) : tint.opacity(0.06)))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(disabled)
        .onHover { hover = $0 }
    }
}

private struct MenuPeerRow: View {
    let title: String
    let symbol: String
    let peers: [Peer]
    let isOnline: (Peer) -> Bool
    let action: (Peer) -> Void
    @State private var hover = false

    var body: some View {
        Menu {
            ForEach(peers) { p in
                Button(p.name + (isOnline(p) ? "" : " (offline)")) { action(p) }
            }
        } label: {
            HStack(spacing: 8) {
                Image(systemName: symbol)
                    .foregroundStyle(peers.isEmpty ? .tertiary : .secondary)
                    .frame(width: 18)
                Text(title)
                    .font(.callout)
                    .foregroundStyle(peers.isEmpty ? .tertiary : .primary)
                Spacer()
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 5)
            .background(RoundedRectangle(cornerRadius: 6, style: .continuous).fill(hover && !peers.isEmpty ? Color.primary.opacity(0.08) : .clear))
            .contentShape(Rectangle())
        }
        .menuStyle(.borderlessButton)
        .menuIndicator(.visible)
        .disabled(peers.isEmpty)
        .onHover { hover = $0 }
    }
}

private struct MenuWarningRow: View {
    let deviceName: String
    let warning: HealthWarning
    let action: () -> Void
    @State private var hover = false

    var body: some View {
        Button(action: action) {
            HStack(alignment: .top, spacing: 8) {
                Image(systemName: warning.symbol)
                    .foregroundStyle(.orange)
                    .frame(width: 18)
                    .padding(.top, 1)
                VStack(alignment: .leading, spacing: 1) {
                    Text("\(deviceName): \(warning.message)")
                        .font(.callout.weight(.medium))
                        .foregroundStyle(.primary)
                    Text(warning.hint)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                        .lineLimit(2)
                }
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 6)
            .background(RoundedRectangle(cornerRadius: 6, style: .continuous).fill(hover ? Color.orange.opacity(0.14) : Color.orange.opacity(0.08)))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { hover = $0 }
    }
}

private struct MenuRunningRow: View {
    @ObservedObject var session: Session
    let onOpen: () -> Void
    let onStop: () -> Void
    @State private var hover = false

    var body: some View {
        HStack(spacing: 8) {
            Button(action: onOpen) {
                HStack(spacing: 8) {
                    ProgressView().controlSize(.mini).scaleEffect(0.75)
                    Text(session.title).font(.callout).lineLimit(1)
                    Spacer()
                }
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            IconButton(symbol: "stop.fill", help: "Stop", tint: Theme.red, size: 22) { onStop() }
        }
        .padding(.horizontal, 8)
        .padding(.vertical, 4)
        .background(RoundedRectangle(cornerRadius: 6, style: .continuous).fill(hover ? Color.primary.opacity(0.07) : .clear))
        .onHover { hover = $0 }
    }
}

private struct MenuFooterButton: View {
    let title: String
    let action: () -> Void
    @State private var hover = false

    var body: some View {
        Button(action: action) {
            Text(title)
                .font(.callout)
                .foregroundStyle(hover ? .primary : .secondary)
                .padding(.horizontal, 8)
                .padding(.vertical, 4)
                .background(RoundedRectangle(cornerRadius: 5, style: .continuous).fill(hover ? Color.primary.opacity(0.08) : .clear))
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { hover = $0 }
    }
}

struct MenuDeviceRow: View {
    let device: Overview
    let action: () -> Void
    @State private var hover = false

    var body: some View {
        Button(action: action) {
            HStack(spacing: 8) {
                StatusDot(color: device.online || device.isLocal ? Theme.green : Color.secondary.opacity(0.4), size: 8)
                Text(device.name)
                    .font(.callout.weight(.medium))
                    .lineLimit(1)
                if !(device.warnings ?? []).isEmpty {
                    Image(systemName: "exclamationmark.triangle.fill")
                        .foregroundStyle(.orange)
                        .imageScale(.small)
                        .help(plural(device.warnings?.count ?? 0, "warning"))
                }
                Spacer(minLength: 8)
                if let h = device.history, h.count > 1 {
                    LoadSparkline(samples: h).frame(width: 64, height: 18)
                }
                if let st = device.stats {
                    Text(verbatim: "\(Int((st.cpuShare * 100).rounded()))%")
                        .font(.callout.monospacedDigit())
                        .foregroundStyle(.secondary)
                        .frame(width: 40, alignment: .trailing)
                } else {
                    Text("Offline")
                        .font(.caption)
                        .foregroundStyle(.tertiary)
                        .frame(width: 40, alignment: .trailing)
                }
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 6)
            .background(RoundedRectangle(cornerRadius: 6, style: .continuous).fill(hover ? Color.primary.opacity(0.08) : .clear))
            .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .onHover { hover = $0 }
        .accessibilityLabel("\(device.name), \(device.online || device.isLocal ? "online" : "offline")")
    }
}

/// CPU of the last hour as a small area chart.
struct LoadSparkline: View {
    let samples: [Sample]
    var body: some View {
        Chart(samples) { s in
            AreaMark(x: .value("Time", s.date), y: .value("CPU", s.cpu))
                .interpolationMethod(.monotone)
                .foregroundStyle(
                    LinearGradient(
                        colors: [Color.accentColor.opacity(0.28), Color.accentColor.opacity(0.02)],
                        startPoint: .top,
                        endPoint: .bottom
                    )
                )
            LineMark(x: .value("Time", s.date), y: .value("CPU", s.cpu))
                .interpolationMethod(.monotone)
                .foregroundStyle(Color.accentColor)
                .lineStyle(StrokeStyle(lineWidth: 1.3))
        }
        .chartYScale(domain: 0...1)
        .chartXAxis(.hidden)
        .chartYAxis(.hidden)
        .chartLegend(.hidden)
    }
}
