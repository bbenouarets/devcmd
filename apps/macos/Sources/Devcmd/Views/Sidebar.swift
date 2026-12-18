import SwiftUI

/// The navigator: a native source list with collapsible sections.
struct SidebarView: View {
    @EnvironmentObject var store: Store
    @AppStorage("sidebar.collapsed") private var collapsedRaw = ""

    private var totalWarnings: Int {
        store.overview.reduce(0) { $0 + ($1.warnings?.count ?? 0) }
    }

    var body: some View {
        List(selection: Binding<Page?>(get: { store.page }, set: { if let p = $0 { store.open(p) } })) {
            section("Devices") {
                row(.dashboard, badge: totalWarnings)
                deviceRow(
                    .device("local"),
                    name: store.state?.device.name ?? "This device",
                    online: true,
                    note: "local",
                    overview: store.overview(for: nil)
                )
                ForEach(store.peers) { p in
                    deviceRow(
                        .device(p.slug),
                        name: p.name,
                        online: store.online(p.slug),
                        note: nil,
                        overview: store.overview(for: p.slug)
                    )
                }
            }
            section("Project") {
                row(.build)
                row(.benchmarks)
                row(.release)
                row(.profile)
                row(.devcontainer)
                row(.handoff, badge: store.state?.handoffs.count ?? 0)
            }
            section("Services") {
                row(.docker)
                row(.databases)
                row(.ports)
                row(.logs)
            }
            section("Sync") {
                row(.vaults, badge: store.state?.vaults.reduce(0) { $0 + $1.conflicts.count } ?? 0)
                row(.mirrors)
                row(.files)
            }
            section("Automation") {
                row(.schedules)
                row(.storage)
                row(.clean)
            }
            section("Security") {
                row(.sharing)
                row(.security)
            }
        }
        .listStyle(.sidebar)
        .toolbar {
            ToolbarItem {
                Button { store.chooseProject() } label: {
                    Label("Open Project", systemImage: "folder.badge.plus")
                }
                .help(store.project.map { "Project: \($0.path) – open another (⌘O)" } ?? "Open a project (⌘O)")
                .accessibilityLabel("Open Project")
            }
        }
    }

    private var collapsed: Set<String> {
        Set(collapsedRaw.split(separator: ",").map(String.init))
    }

    @ViewBuilder
    private func section<C: View>(_ title: String, @ViewBuilder content: () -> C) -> some View {
        Section(isExpanded: Binding(
            get: { !collapsed.contains(title) },
            set: { open in
                var c = collapsed
                if open { c.remove(title) } else { c.insert(title) }
                collapsedRaw = c.sorted().joined(separator: ",")
            }
        )) {
            content()
        } header: {
            Text(title)
        }
    }

    @ViewBuilder
    private func row(_ page: Page, badge: Int = 0) -> some View {
        let title = page.title(store)
        Label(title, systemImage: page.symbol)
            .badge(badge)
            .tag(page)
    }

    @ViewBuilder
    private func deviceRow(_ page: Page, name: String, online: Bool, note: String?, overview: Overview?) -> some View {
        let warnings = overview?.warnings?.count ?? 0
        Label {
            HStack(spacing: 6) {
                Text(name).lineLimit(1)
                Spacer(minLength: 4)
                if let note {
                    Text(note)
                        .font(.caption2)
                        .foregroundStyle(.secondary)
                }
                if warnings > 0 {
                    Image(systemName: "exclamationmark.triangle.fill")
                        .font(.caption2)
                        .foregroundStyle(.orange)
                        .accessibilityLabel(plural(warnings, "warning"))
                }
                StatusDot(color: online ? Theme.green : Color.secondary.opacity(0.45), size: 7)
            }
        } icon: {
            Image(systemName: page.symbol)
        }
        .tag(page)
        .help(deviceTooltip(name: name, online: online, overview: overview))
        .contextMenu {
            if case .device(let slug) = page {
                if slug == "local" {
                    Button("Open Shell in Terminal") {
                        CLI.openInTerminal(["shell"], in: store.project, title: "shell · \(name)")
                    }
                    if let fp = store.state?.device.shortFingerprint {
                        Button("Copy Certificate Fingerprint") {
                            NSPasteboard.general.clearContents()
                            NSPasteboard.general.setString(fp, forType: .string)
                            store.show("Certificate fingerprint copied")
                        }
                    }
                } else {
                    Button("Open Shell in Terminal") {
                        CLI.openInTerminal(["shell", "--on", slug], title: "shell · \(name)")
                    }
                    Button("Send Clipboard") { Task { await store.clipboard(to: slug) } }
                    Button("Fetch Clipboard") { Task { await store.clipboard(from: slug) } }
                    Divider()
                    Button("Send Files…") {
                        let paths = pickPaths(prompt: "Send")
                        if !paths.isEmpty { store.run("send → \(name)", ["send"] + paths.map(\.path) + ["--to", slug], icon: "paperplane") }
                    }
                    if !online {
                        Button("Wake") { store.run("wake \(name)", ["wake", slug], icon: "power", refreshAfter: true) }
                    }
                }
            }
        }
    }

    private func deviceTooltip(name: String, online: Bool, overview: Overview?) -> String {
        var parts = [name, online ? "Online" : "Offline"]
        if let p = overview?.platform, !p.isEmpty { parts.append(p) }
        if let s = overview?.stats {
            parts.append("CPU \(Int((s.cpuShare * 100).rounded()))%")
            parts.append("RAM \(Int((s.memShare * 100).rounded()))%")
        }
        return parts.joined(separator: " · ")
    }
}
